//! `cargo cuprite skin`: the analog skin of a renderer of schematics, changed for the drawings of
//! `cuprite_wire::schematic`. See `doc/schematic.md` of `cuprite_wire`.

/// The symbols the skins of the renderers do not have. `cuprite_wire::schematic` writes cells of these types
/// with `SchematicOptions::mosfet_symbols`.
const SYMBOLS: &str = include_str!("skin_symbols.svg");

/// The compaction of the layout, on which netlist2svg fails for some circuits, and what turns it off
/// (`doc/dev/netlistsvg.md` section 4).
const COMPACTION: [&str; 2] = [
    "postCompaction.strategy=\"4\"",
    "postCompaction.strategy=\"0\"",
];

/// `skin` without the compaction and with those of [`SYMBOLS`] it does not have. A skin changed before is
/// returned as it is.
pub fn changed(skin: &str) -> Result<String, String> {
    if !skin.contains("val=\"q_npn\"") {
        return Err("this is not an analog skin of netlist2svg or netlistsvg (analog.svg)".into());
    }
    let [compaction, without] = COMPACTION;
    if !skin.contains(compaction) && !skin.contains(without) {
        return Err(format!(
            "this skin has no {compaction}, so it is of a version of the renderer that cargo cuprite \
             does not know"
        ));
    }
    let skin = skin.replace(compaction, without);
    let (known, missing): (Vec<&str>, Vec<&str>) = (["q_nmos", "q_pmos"].into_iter())
        .partition(|name| skin.contains(&format!("val=\"{name}\"")));
    if missing.is_empty() {
        return Ok(skin);
    }
    let symbols = (known.into_iter()).fold(SYMBOLS.to_string(), |symbols, name| {
        without_symbol(&symbols, name)
    });
    let end = (skin.rfind("</svg>")).ok_or("this skin has no </svg> at its end")?;
    Ok(format!("{}{symbols}{}", &skin[..end], &skin[end..]))
}

/// `symbols` without the `<g>` of the type `name`, which has only empty elements `<g .../>` in it.
fn without_symbol(symbols: &str, name: &str) -> String {
    const END: &str = "</g>";
    let start = (symbols.find(&format!("<g s:type=\"{name}\""))).expect("a symbol of SYMBOLS");
    let len = symbols[start..].find(END).expect("the symbol ends") + END.len();
    format!("{}{}", &symbols[..start], &symbols[start + len..])
}

#[cfg(test)]
mod tests {
    use super::*;

    const SKIN: &str = "<svg><s:layoutEngine org.eclipse.elk.layered.compaction.postCompaction.strategy=\"4\"/>\
                        <g><s:alias val=\"q_npn\"/></g></svg>\n";

    #[test]
    fn test_changed() {
        let skin = changed(SKIN).unwrap();
        assert!(skin.contains("strategy=\"0\"") && !skin.contains("strategy=\"4\""));
        for alias in ["q_npn", "q_nmos", "q_pmos"] {
            assert_eq!(skin.matches(&format!("val=\"{alias}\"")).count(), 1);
        }
        assert!(skin.ends_with("<!-- MOSFETs -->\n</svg>\n"));
        assert_eq!(changed(&skin).unwrap(), skin);
    }

    /// A skin with a symbol of its own for one of the types keeps it and gets the other.
    #[test]
    fn test_one_symbol() {
        for (own, other) in [("q_nmos", "q_pmos"), ("q_pmos", "q_nmos")] {
            let symbol = format!("<g s:type=\"mine\"><s:alias val=\"{own}\"/></g>");
            let skin = changed(&SKIN.replace("</svg>", &format!("{symbol}</svg>"))).unwrap();
            assert!(skin.contains(&symbol));
            for alias in [own, other] {
                assert_eq!(skin.matches(&format!("val=\"{alias}\"")).count(), 1);
            }
            assert!(!skin.contains(&format!("s:type=\"{own}\"")));
            assert!(skin.contains(&format!("s:type=\"{other}\"")));
            assert_eq!(skin.matches("<g").count(), 1 + 1 + 4, "{skin}");
            assert_eq!(skin.matches("</g>").count(), 3, "{skin}");
            assert_eq!(changed(&skin).unwrap(), skin);
        }
    }

    #[test]
    fn test_other_files() {
        let error = |skin: &str| changed(skin).unwrap_err();
        assert!(error("<svg></svg>").contains("not an analog skin"));
        let unknown = SKIN.replace("strategy=\"4\"", "");
        assert!(error(&unknown).contains("does not know"));
    }
}
