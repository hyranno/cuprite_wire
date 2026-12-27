//! The constants of the parameters of a part's models.

use super::{OptionKey, PartError, err_at};
use crate::{
    binding::ModelInfo,
    sim::{Elements, SpiceDef},
};

/// The associated constant of a parameter of a `.subckt`, for an instance to set it by.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParamConstant {
    /// `PARAM_VOS`.
    pub constant: String,
    /// The parameter, as the library writes it (as `params` does if the library is deferred).
    pub param: String,
    /// The `.subckt`s with the parameter and their defaults, which are not known if the library is
    /// deferred. Several elements with the same model are listed once.
    pub models: Vec<(String, Option<String>)>,
}

/// The constants of the parameters on the `.subckt` lines of the models. Of a deferred library, which is
/// not read (so that the part is the same with and without it), they are those given in `params`.
///
/// An instance sets a parameter on every element of the part, so one that an element does not have has no
/// constant: using it is always an error. `pins` are the entries of the option and `pin_constants` those
/// made of them.
///
/// # Errors
///
/// If a pin has the constant of a parameter.
pub(super) fn param_constants(
    spice: &SpiceDef,
    pins: &[(String, String)],
    pin_constants: &[(String, String)],
) -> Result<Vec<ParamConstant>, PartError> {
    let SpiceDef::Elements(Elements { elements, .. }) = spice else {
        return Ok(Vec::new());
    };
    let models: Option<Vec<&ModelInfo>> = (elements.iter())
        .map(|element| element.info.as_ref().filter(|_| element.device == 'X'))
        .collect();
    let Some(models) = models else {
        return Ok(Vec::new());
    };
    let mut constants: Vec<ParamConstant> = Vec::new();
    for info in &models {
        let defaults = (info.params.iter()).map(|(name, value)| (name, Some(value.clone())));
        let given = info.deferred_params.iter().map(|name| (name, None));
        for (param, default) in defaults.chain(given) {
            let constant = format!("PARAM_{}", param.to_ascii_uppercase());
            let model = (info.name.clone(), default);
            if let Some(known) = constants.iter_mut().find(|c| c.constant == constant) {
                if !known.models.contains(&model) {
                    known.models.push(model);
                }
            } else if is_name(param) && models.iter().all(|info| may_have(info, param)) {
                constants.push(ParamConstant {
                    constant,
                    param: param.clone(),
                    models: vec![model],
                });
            }
        }
    }
    for ParamConstant {
        constant, param, ..
    } in &constants
    {
        if let Some((_, id)) = pin_constants.iter().find(|(name, _)| name == constant)
            && let Some(entry) = pins.iter().position(|(_, given)| given == id)
        {
            return err_at(
                OptionKey::Pins,
                entry,
                format!(
                    "pin ID {id:?} would make the constant {constant}, which is that of the \
                     parameter {param} of the model"
                ),
            );
        }
    }
    Ok(constants)
}

/// Whether an instance can set the parameter: the characters `PartExt::with_spice_params` takes.
fn is_name(param: &str) -> bool {
    !param.is_empty() && (param.chars()).all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Whether an instance of the model may set the parameter, as far as its parameters are known.
fn may_have(info: &ModelInfo, param: &str) -> bool {
    (info.instance_params.as_ref())
        .is_none_or(|known| known.iter().any(|name| name.eq_ignore_ascii_case(param)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        sim::{Args, ElementDef},
        spice_lib::Dialect,
        test_util::{pairs, strings},
    };

    /// An element of the `.subckt` `name` with `params` on its line and `body` in its body.
    fn subckt(name: &str, params: &[(&str, &str)], body: &[&str]) -> ElementDef {
        let names = params.iter().map(|(name, _)| *name).chain(body.to_vec());
        ElementDef {
            device: 'X',
            suffix: String::new(),
            nodes: Vec::new(),
            args: Args::Fixed(name.into()),
            models: Vec::new(),
            dialect: Dialect::Ngspice,
            info: Some(ModelInfo {
                path: "lib".into(),
                name: name.into(),
                model_type: None,
                sim_device: "SUBCKT",
                ports: Vec::new(),
                params: pairs(params),
                deferred_params: Vec::new(),
                instance_params: Some(names.map(String::from).collect()),
                floating_gnd: Vec::new(),
                inner_gnd: Vec::new(),
                dialect: Dialect::Ngspice,
                dialect_reason: String::new(),
            }),
        }
    }

    fn deferred(name: &str, given: &[&str]) -> ElementDef {
        let mut element = subckt(name, &[], &[]);
        let info = element.info.as_mut().unwrap();
        info.deferred_params = strings(given);
        info.instance_params = None;
        element
    }

    fn spice(elements: Vec<ElementDef>) -> SpiceDef {
        SpiceDef::Elements(Elements {
            elements,
            unused_pins: Vec::new(),
            ignored_pins: Vec::new(),
        })
    }

    fn constants(elements: Vec<ElementDef>) -> Vec<ParamConstant> {
        param_constants(&spice(elements), &[], &[]).unwrap()
    }

    fn constant(constant: &str, param: &str, models: &[(&str, Option<&str>)]) -> ParamConstant {
        ParamConstant {
            constant: constant.into(),
            param: param.into(),
            models: (models.iter())
                .map(|(model, default)| (model.to_string(), default.map(String::from)))
                .collect(),
        }
    }

    /// The parameters of the `.subckt` line, but not those of the body and those no instance can set.
    #[test]
    fn test_one_model() {
        let params = [("vos", "0"), ("2x", "1"), ("a.b", "1")];
        assert_eq!(
            constants(vec![subckt("amp", &params, &["int"])]),
            [
                constant("PARAM_VOS", "vos", &[("amp", Some("0"))]),
                constant("PARAM_2X", "2x", &[("amp", Some("1"))]),
            ]
        );
    }

    /// Only parameters that every element has: an instance sets them on all.
    #[test]
    fn test_several_models() {
        let amp = || subckt("amp", &[("gain", "10")], &[]);
        let of_amp = constant("PARAM_GAIN", "gain", &[("amp", Some("10"))]);
        assert_eq!(constants(vec![amp(), amp()]), std::slice::from_ref(&of_amp));
        let other = subckt("other", &[("GAIN", "5"), ("rout", "1")], &[]);
        assert_eq!(
            constants(vec![amp(), other]),
            [constant(
                "PARAM_GAIN",
                "gain",
                &[("amp", Some("10")), ("other", Some("5"))]
            )]
        );
        let in_body = subckt("body", &[], &["GAIN"]);
        assert_eq!(constants(vec![amp(), in_body]), [of_amp]);
        // An element that is not a subcircuit takes none of them.
        let mut diode = subckt("diode", &[], &[]);
        diode.device = 'D';
        assert_eq!(constants(vec![amp(), diode]), []);
    }

    #[test]
    fn test_deferred() {
        assert_eq!(
            constants(vec![deferred("vsup", &["VTH"])]),
            [constant("PARAM_VTH", "VTH", &[("vsup", None)])]
        );
        assert_eq!(constants(vec![deferred("vsup", &[])]), []);
    }

    #[test]
    fn test_pin_with_the_same_constant() {
        let spice = spice(vec![subckt("amp", &[("vos", "0")], &[])]);
        let pins = pairs(&[("1", "out"), ("2", "param_vos")]);
        let pin_constants = pairs(&[("OUT", "out"), ("PARAM_VOS", "param_vos")]);
        let error = param_constants(&spice, &pins, &pin_constants).unwrap_err();
        assert_eq!((error.key, error.entry), (OptionKey::Pins, Some(1)));
        // A pin named like the parameter is no clash.
        let pins = pairs(&[("2", "vos")]);
        let pin_constants = pairs(&[("VOS", "vos")]);
        assert!(param_constants(&spice, &pins, &pin_constants).is_ok());
    }
}
