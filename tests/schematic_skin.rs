//! The symbols `cargo cuprite skin` adds to the skins of the renderers are those the schematics use. A renderer
//! would draw a cell of an unknown type as a box, and drop an unknown port, without an error.

const SYMBOLS: &str = include_str!("../crates/cargo_cuprite/src/skin_symbols.svg");
const DRAWING: &str = include_str!("golden/mosfets_schematic.json");

/// The parts of `text` between `start` and the next `"`.
fn quoted<'a>(text: &'a str, start: &str) -> Vec<&'a str> {
    let after = text.split(start).skip(1);
    after.map(|rest| rest.split('"').next().unwrap()).collect()
}

#[test]
fn test_mosfet_symbols() {
    let options = cuprite_wire::schematic::SchematicOptions::new();
    options.mosfet_symbols(SYMBOLS).unwrap();
    for cell_type in ["q_nmos", "q_pmos"] {
        let symbol = SYMBOLS
            .split("</g>\n")
            .find(|symbol| quoted(symbol, "<s:alias val=\"") == [cell_type])
            .unwrap_or_else(|| panic!("no {cell_type} in the skin"));
        let cell = DRAWING
            .lines()
            .find(|line| line.contains(&format!("\"type\": \"{cell_type}\"")))
            .unwrap_or_else(|| panic!("no {cell_type} in the drawing"));
        // The port on top is an input, that at the bottom an output.
        for (pin, position) in quoted(symbol, "s:pid=\"")
            .into_iter()
            .zip(quoted(symbol, "s:position=\""))
        {
            let direction = if position == "bottom" {
                "output"
            } else {
                "input"
            };
            let port = format!("\"{pin}\": \"{direction}\"");
            assert!(cell.contains(&port), "{port}: {cell}");
        }
        assert_eq!(quoted(symbol, "s:pid=\"").len(), 3);
    }
}
