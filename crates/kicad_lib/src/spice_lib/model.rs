//! Reading and changing a `.model` statement: [`ModelStatement`].

use std::ops::Range;

#[cfg(doc)]
use super::{Definition, DialectHint};
use super::{SpiceLib, statements};

/// A `.model` statement (the text of a [`Definition`]) on one line, without comments, whose parameters can
/// be read and set. ngspice reads the last of several values of a parameter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelStatement {
    text: String,
    name: Range<usize>,
    model_type: Range<usize>,
    /// The ranges of the name and of the value of each `name=value`.
    params: Vec<(Range<usize>, Range<usize>)>,
    /// Where a parameter is added: before the first `)`, as ngspice 44.2 ignores those after it for some
    /// types (`VDMOS(...) Vto=1`), or at the end.
    end: usize,
}

impl ModelStatement {
    /// Reads `text`. `None` if it does not start with a `.model` with a name and a type.
    pub fn parse(text: &str) -> Option<Self> {
        let text = statements(text).into_iter().next()?.text;
        let mut words = Words { text: &text, at: 0 };
        let keyword = words.word("=(),")?;
        if !text[keyword].eq_ignore_ascii_case(".model") {
            return None;
        }
        let name = words.word("")?;
        let model_type = words.word("(")?;
        let mut params = Vec::new();
        while let Some(param) = words.word("=(),") {
            if words.skip("=") {
                let Some(value) = words.word("(),") else {
                    break;
                };
                params.push((param, value));
            }
        }
        let end = words.first_closed(name.end).unwrap_or(text.len());
        let end = text[..end].trim_end().len();
        Some(ModelStatement {
            name,
            model_type,
            params,
            end,
            text,
        })
    }

    /// The statement, without a line break at the end.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The parameters set, with their values as written.
    pub fn params(&self) -> impl DoubleEndedIterator<Item = (&str, &str)> {
        (self.params.iter())
            .map(|(name, value)| (&self.text[name.clone()], &self.text[value.clone()]))
    }

    /// The value of the parameter `name` (case-insensitively), as written.
    pub fn param(&self, name: &str) -> Option<&str> {
        (self.params().rev())
            .find(|(param, _)| param.eq_ignore_ascii_case(name))
            .map(|(_, value)| value)
    }

    /// The statement with the parameter `name` set to `value`, one token: replaced wherever it is
    /// set (case-insensitively), or else added.
    #[must_use]
    #[expect(
        clippy::missing_panics_doc,
        reason = "what `parse` needs is before the parameters"
    )]
    pub fn with_param(&self, name: &str, value: &str) -> Self {
        let mut text = self.text.clone();
        let mut found = false;
        for (param, range) in self.params.iter().rev() {
            if self.text[param.clone()].eq_ignore_ascii_case(name) {
                text.replace_range(range.clone(), value);
                found = true;
            }
        }
        if !found {
            let space = if text[..self.end].ends_with('(') {
                ""
            } else {
                " "
            };
            text.insert_str(self.end, &format!("{space}{name}={value}"));
        }
        ModelStatement::parse(&text).expect("the keyword, the name and the type stay")
    }

    /// The statement with the name `name`.
    ///
    /// # Panics
    ///
    /// If `name` is not one word.
    #[must_use]
    pub fn with_name(&self, name: &str) -> Self {
        assert!(
            !name.is_empty() && !name.contains(char::is_whitespace),
            "the name of a model is one word: {name:?}"
        );
        let mut text = self.text.clone();
        text.replace_range(self.name.clone(), name);
        ModelStatement::parse(&text).expect("the keyword and the type stay")
    }

    /// Whether it has something that ngspice reads only in the compatibility mode of a dialect: a
    /// [`DialectHint`], a temperature parameter of PSpice (`T_MEASURED`), which ngspice 44.2
    /// renames in its PSpice mode and ignores with a warning in the others, a switch of PSpice (`VSWITCH`),
    /// or an ideal diode of LTspice (`D(Ron=1 Vfwd=0.4)`), which is a plain diode in the others.
    pub fn needs_dialect(&self) -> bool {
        let is_one_of =
            |word: &str, words: &[&str]| words.iter().any(|w| w.eq_ignore_ascii_case(word));
        let has_param = |names: &[&str]| self.params().any(|(name, _)| is_one_of(name, names));
        let model_type = &self.text[self.model_type.clone()];
        SpiceLib::parse(&self.text).is_ok_and(|lib| !lib.hints.is_empty())
            || is_one_of(model_type, &PSPICE_SWITCHES)
            || has_param(&PSPICE_TEMPERATURES)
            || (model_type.eq_ignore_ascii_case("d") && has_param(&LTSPICE_IDEAL_DIODE))
    }
}

/// The types of PSpice's `.model` that ngspice translates.
const PSPICE_SWITCHES: [&str; 2] = ["vswitch", "iswitch"];

/// The parameters that make a diode of LTspice an ideal one, each on its own.
const LTSPICE_IDEAL_DIODE: [&str; 9] = [
    "ron",
    "roff",
    "vfwd",
    "vrev",
    "rrev",
    "ilimit",
    "revilimit",
    "epsilon",
    "revepsilon",
];

/// The temperature parameters of PSpice's `.model`.
const PSPICE_TEMPERATURES: [&str; 4] = ["t_abs", "t_measured", "t_rel_global", "t_rel_local"];

/// The words of a statement, with their places.
struct Words<'a> {
    text: &'a str,
    at: usize,
}

impl Words<'_> {
    /// The next word, which ends at whitespace or one of `separators` outside braces, brackets and
    /// quotes. Parentheses and commas before it are skipped.
    fn word(&mut self, separators: &str) -> Option<Range<usize>> {
        let is_space = |c: char| c.is_whitespace() || "(),".contains(c);
        self.at += self.text[self.at..].find(|c| !is_space(c))?;
        let start = self.at;
        let mut nesting = Nesting::default();
        let end = (self.text[start..].char_indices())
            .find(|&(_, c)| nesting.is_outside(c) && (c.is_whitespace() || separators.contains(c)))
            .map_or(self.text.len(), |(i, _)| start + i);
        // A separator that starts a word, such as a stray `=`, is a word.
        self.at = if end == start { start + 1 } else { end };
        Some(start..self.at)
    }

    /// Skips `text` after any whitespace, if it follows.
    fn skip(&mut self, text: &str) -> bool {
        let rest = self.text[self.at..].trim_start();
        let found = rest.starts_with(text);
        if found {
            self.at = self.text.len() - rest.len() + text.len();
        }
        found
    }

    /// The first `)` after `start` outside braces, brackets and quotes.
    fn first_closed(&self, start: usize) -> Option<usize> {
        let mut nesting = Nesting::default();
        (self.text[start..].char_indices())
            .find(|&(_, c)| nesting.is_outside(c) && c == ')')
            .map(|(i, _)| start + i)
    }
}

/// Whether a character is outside `{...}`, `[...]` and quotes, reading them in order.
#[derive(Default)]
struct Nesting {
    depth: usize,
    quote: Option<char>,
}

impl Nesting {
    /// Reads `c`; false for the delimiters too.
    fn is_outside(&mut self, c: char) -> bool {
        match (self.quote, c) {
            (Some(quote), _) => {
                if c == quote {
                    self.quote = None;
                }
                return false;
            }
            (None, '\'' | '"') => self.quote = Some(c),
            (None, '{' | '[') => self.depth += 1,
            (None, '}' | ']') => {
                self.depth = self.depth.saturating_sub(1);
                return false;
            }
            (None, _) => {}
        }
        self.depth == 0 && self.quote.is_none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_model_statement() {
        let set = |text: &str| {
            let model = ModelStatement::parse(text).unwrap();
            model
                .with_name("new")
                .with_param("Vto", "2.5")
                .text()
                .to_string()
        };
        assert_eq!(
            set(".model M VDMOS(vto=2.0 Kp=1)\n"),
            ".model new VDMOS(vto=2.5 Kp=1)"
        );
        // Continuation lines, comments and spaces.
        assert_eq!(
            set(".MODEL M VDMOS ( Kp = 1 ; one\n* two\n+ VTO = 2.0 , pchan )"),
            ".MODEL new VDMOS ( Kp = 1  VTO = 2.5 , pchan )"
        );
        // Every one of a repeated parameter, also after `)`.
        assert_eq!(
            set(".model M NMOS(Vto=1 Vto=2) Vto=3"),
            ".model new NMOS(Vto=2.5 Vto=2.5) Vto=2.5"
        );
        // Added inside the parentheses, not to a name it is a part of.
        assert_eq!(
            set(".model M NMOS(Vto2={(1+2) * 3} ) Kp=1"),
            ".model new NMOS(Vto2={(1+2) * 3} Vto=2.5 ) Kp=1"
        );
        assert_eq!(
            set(".model M NMOS level=1"),
            ".model new NMOS level=1 Vto=2.5"
        );
        assert_eq!(set(".model M NMOS()"), ".model new NMOS(Vto=2.5)");
        assert_eq!(set(".model M NMOS"), ".model new NMOS Vto=2.5");
        assert_eq!(
            set(".model M NMOS(a=[0 1] b='x y')"),
            ".model new NMOS(a=[0 1] b='x y' Vto=2.5)"
        );
        // Neither the name nor the type is a parameter.
        assert_eq!(set(".model Vto Vto(Is=1)"), ".model new Vto(Is=1 Vto=2.5)");

        let model = ModelStatement::parse(".model M D(Is = 1n off RS={r*2} is=2n)").unwrap();
        let params: Vec<_> = model.params().collect();
        assert_eq!(params, [("Is", "1n"), ("RS", "{r*2}"), ("is", "2n")]);
        assert_eq!(model.param("IS"), Some("2n"));
        assert_eq!(model.param("off"), None);
        for text in ["", ".model", ".model M", ".subckt a b c\n.ends"] {
            assert_eq!(ModelStatement::parse(text), None, "{text}");
        }
        for text in [".model M D(a=", ".model M D(a==1)", ".model M D(={'"] {
            let _ = ModelStatement::parse(text).unwrap().with_param("x", "1");
        }
    }

    #[test]
    fn test_model_that_needs_its_dialect() {
        let needs = |text: &str| ModelStatement::parse(text).unwrap().needs_dialect();
        assert!(needs(".model M D(Is={IF(1>0,1n,1u)})"));
        assert!(needs(".model M D(Is=1n T_Measured=100)"));
        assert!(!needs(".model M D(Is=1n TNOM=100)"));
        for param in [
            "Ron=1",
            "ROFF=1G",
            "Vfwd=0.4",
            "Vrev=5",
            "Epsilon=0.1",
            "Ilimit=2",
        ] {
            assert!(needs(&format!(".model M D({param})")), "{param}");
        }
        assert!(!needs(".model M VDMOS(Ron=1)"));
        assert!(!needs(".model M SW(Ron=1 Roff=1G)"));
        assert!(needs(".model M vswitch(Ron=1 Von=3)"));
        assert!(needs(".model M ISWITCH (Ron=1 Ion=3)"));
    }
}
