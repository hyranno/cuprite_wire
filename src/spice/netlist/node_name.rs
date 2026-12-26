//! The names of the nodes in a SPICE netlist, made from the names of the nets.

use super::GROUND;
use crate::naming::plain_text;

/// Converts a net name to a SPICE node name like KiCad: escapes are undone, text markup is
/// replaced by its text (`~{CS}` -> `~CS`, `V_{OUT}` -> `VOUT`, `x^{2}` -> `x2`),
/// `% ( ) , [ ] < > ~` and whitespace become `_` (`Net-(R1-Pad2)` -> `Net-_R1-Pad2_`,
/// `Net-(U1-~{CS})` -> `Net-_U1-_CS_`),
/// a leading `//` (a comment in ngspice) becomes `/root/`, and the ground net (`GND` in any case, or `0`)
/// becomes [`GROUND`].
///
/// Unlike KiCad, it adds a `_` to the words `limit`, `temper`, `gauss`, `agauss`, `unif` and `aunif` (in
/// any case) in the name (`/x/LIMIT` -> `/x/LIMIT_`): ngspice reads them as its functions in the
/// expression of a `B` source with the voltage of the node, and fails or crashes.
pub fn spice_node_name(net_name: &str) -> String {
    let name: String = plain_text(net_name)
        .chars()
        .map(|c| match c {
            '%' | '(' | ')' | ',' | '[' | ']' | '<' | '>' | '~' => '_',
            c if c.is_whitespace() => '_',
            c => c,
        })
        .collect();
    if name == GROUND || name.eq_ignore_ascii_case("GND") {
        GROUND.to_string()
    } else if let Some(rest) = name.strip_prefix("//") {
        escape_functions(&format!("/root/{rest}"))
    } else {
        escape_functions(&name)
    }
}

/// The words ngspice 44.2 looks for in the text of an expression without regard to the `V(...)`
/// they are in (`inp_parse_temper` and `eval_agauss` in `inp.c`). Other names of functions and
/// variables are safe.
const MISREAD_WORDS: [&str; 6] = ["limit", "temper", "gauss", "agauss", "unif", "aunif"];

/// `name` with a `_` after each of [`MISREAD_WORDS`] in it. They are delimited as ngspice does it
/// (`search_identifier` in `inpcom.c`), by the characters of operators.
fn escape_functions(name: &str) -> String {
    let mut escaped = String::new();
    for piece in name.split_inclusive(is_operator) {
        let word = piece.trim_end_matches(is_operator);
        escaped.push_str(word);
        if MISREAD_WORDS.iter().any(|w| word.eq_ignore_ascii_case(w)) {
            escaped.push('_');
        }
        escaped.push_str(&piece[word.len()..]);
    }
    escaped
}

/// Whether ngspice reads `c` as an operator in an expression, as far as it can be in a node name.
fn is_operator(c: char) -> bool {
    "+-*/^:?!&|\\".contains(c)
}

/// Why a converted node name cannot be used, found by testing ngspice 44.2.
pub(super) fn check_node_name(node: &str) -> Option<String> {
    if node.is_empty() {
        return Some("the name is empty".into());
    }
    if let Some(c) = node.chars().find(|c| !c.is_ascii()) {
        return Some(format!(
            "{c:?} is not ASCII (ngspice replaces it, which can merge nets)"
        ));
    }
    if let Some(c) = node.chars().find(|c| c.is_ascii_control()) {
        return Some(format!("it contains the control character {c:?}"));
    }
    if let Some(c) = node
        .chars()
        .find(|c| matches!(c, '=' | '{' | '}' | '\'' | '"' | ';'))
    {
        return Some(format!("ngspice cannot parse {c:?} in a node name"));
    }
    // A `$` after whitespace starts a comment. A leading `*` or `+` only matters at the start of a line,
    // where node names never are.
    if node.starts_with('$') {
        return Some("a node name cannot start with '$'".into());
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_spice_node_names() {
        let cases = [
            ("/OUT", "/OUT"),
            ("Net-(R1-Pad2)", "Net-_R1-Pad2_"),
            ("Net-(U1-+)", "Net-_U1-+_"),
            ("unconnected-(U1-NC-Pad7)", "unconnected-_U1-NC-Pad7_"),
            ("/amp/I{slash}O", "/amp/I/O"),
            ("/a b,c[d]<e>~f%", "/a_b_c_d__e__f_"),
            ("{slash}{slash}x", "/root/x"),
            ("GND", "0"),
            ("gnd", "0"),
            ("0", "0"),
            ("/GND", "/GND"),
            ("/stage#1/OUT", "/stage#1/OUT"),
            // Markup, as KiCad 10 converts it.
            ("Net-(U1-~{CS})", "Net-_U1-_CS_"),
            ("Net-(U1-~{SYNC}{slash}~{RESET})", "Net-_U1-_SYNC/_RESET_"),
            ("/V_{OUT}", "/VOUT"),
            ("/x^{2}", "/x2"),
            ("/~{A_{1}}", "/_A1"),
            ("/~{a{b}c}", "/_a{b}c"),
            ("/~{open", "/_{open"),
            ("/a{b}", "/a{b}"),
            ("/~{}", "/_"),
            // Words ngspice misreads, as it delimits them.
            ("/x/limit", "/x/limit_"),
            ("LIMIT", "LIMIT_"),
            ("TEMPER/limit", "TEMPER_/limit_"),
            ("Net-(U1-GAUSS-Pad1)", "Net-_U1-GAUSS_-Pad1_"),
            ("Net-(U1-LIMIT)", "Net-_U1-LIMIT_"),
            ("board:Unif", "board:Unif_"),
            ("{slash}{slash}aunif", "/root/aunif_"),
            ("/limit_", "/limit_"),
            ("/x#1/i_limit.1", "/x#1/i_limit.1"),
        ];
        for (net, node) in cases {
            assert_eq!(spice_node_name(net), node, "{net}");
        }
    }

    #[test]
    fn test_invalid_node_names() {
        for node in [
            "/é", "/a=b", "/a{b}", "/a'b", "/a\"b", "/a;b", "$a", "/a\tb",
        ] {
            assert!(
                check_node_name(node).is_some(),
                "{node:?} should be rejected"
            );
        }
        for node in [
            "/a$b",
            "/a*b",
            "/a+b",
            "+5V",
            "*a",
            "-5V",
            "/stage#1/OUT",
            "/a:b.c@d",
            "0",
        ] {
            assert_eq!(check_node_name(node), None, "{node:?} should be accepted");
        }
    }
}
