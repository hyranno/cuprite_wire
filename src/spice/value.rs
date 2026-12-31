//! Numbers and values as written in SPICE netlists and in reports.

use std::fmt;

/// Formats a number for SPICE: plain decimal for moderate magnitudes, exponent form otherwise.
///
/// # Panics
/// If `value` is NaN or infinite, which ngspice cannot read.
#[track_caller]
pub fn spice_number(value: f64) -> String {
    assert!(value.is_finite(), "a SPICE number must be finite: {value}");
    let magnitude = value.abs();
    if value == 0.0 || (1e-3..1e6).contains(&magnitude) {
        format!("{value}")
    } else {
        format!("{value:e}")
    }
}

/// A number written with significant digits (the precision), in exponent form when large or small.
pub(crate) struct Sig(pub(crate) f64);

impl fmt::Display for Sig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let digits = f.precision().unwrap_or(4);
        // No sign for -0.
        let x = self.0 + 0.0;
        let magnitude = if x == 0.0 {
            0
        } else {
            x.abs().log10().floor() as i32
        };
        if (-3..6).contains(&magnitude) {
            let decimals = (digits as i32 - 1 - magnitude).max(0) as usize;
            let text = format!("{x:.decimals$}");
            // Trailing zeros of the decimals say nothing.
            let text = if text.contains('.') {
                text.trim_end_matches('0').trim_end_matches('.')
            } else {
                &text
            };
            f.write_str(text)
        } else {
            write!(f, "{x:.*e}", digits.saturating_sub(1))
        }
    }
}

/// Converts a value in KiCad's notation (SI prefixes with `M` for mega, the RKM code like `4k7`,
/// an optional unit like `100nF`) to SPICE (`4.7k`, `1Meg`, `100n`), for an element of `device`
/// (`R`, `C`, `L`, `V`, `I`), as KiCad does when it writes a SPICE netlist. Parts made by
/// [`kicad_part!`](crate::kicad_part) with `value: param` write their value with it.
///
/// # Errors
///
/// If the value is not such a number.
pub fn spice_value(device: char, value: &str) -> Result<String, String> {
    cuprite_wire_kicad_lib::value::try_to_spice(value, device).map_err(|e| e.message)
}

/// The value of a number as ngspice reads it: a decimal number with an optional exponent, then an
/// optional scale factor (`T`, `G`, `Meg`, `k`, `mil`, `m`, `u`, `n`, `p`, `f`, `a`, any case)
/// and letters that are ignored (`1ms`, `10uF`). `None` for anything else (a variable, an
/// expression).
pub(crate) fn parse_spice_number(text: &str) -> Option<f64> {
    let bytes = text.as_bytes();
    let digits = |from: usize| {
        from + bytes[from..]
            .iter()
            .take_while(|b| b.is_ascii_digit())
            .count()
    };
    let mut end = digits(usize::from(matches!(bytes.first(), Some(b'+' | b'-'))));
    if bytes.get(end) == Some(&b'.') {
        end = digits(end + 1);
    }
    if end == 0 || !bytes[..end].iter().any(u8::is_ascii_digit) {
        return None;
    }
    let mantissa = &text[..end];
    let mut exponent = 0;
    if matches!(bytes.get(end), Some(b'e' | b'E')) {
        let sign = usize::from(matches!(bytes.get(end + 1), Some(b'+' | b'-')));
        let digits_end = digits(end + 1 + sign);
        if digits_end > end + 1 + sign {
            exponent = text[end + 1..digits_end].parse().ok()?;
            end = digits_end;
        }
    }
    let suffix = text[end..].to_ascii_lowercase();
    if !suffix.chars().all(|c| c.is_ascii_alphabetic()) {
        return None;
    }
    // Scaled in the decimal exponent, for the double nearest to the decimal value.
    let (power, factor) = [
        ("meg", 6, 1.0),
        ("mil", -6, 25.4),
        ("t", 12, 1.0),
        ("g", 9, 1.0),
        ("k", 3, 1.0),
        ("m", -3, 1.0),
        ("u", -6, 1.0),
        ("n", -9, 1.0),
        ("p", -12, 1.0),
        ("f", -15, 1.0),
        ("a", -18, 1.0),
    ]
    .into_iter()
    .find(|(prefix, _, _)| suffix.starts_with(prefix))
    .map_or((0, 1.0), |(_, power, factor)| (power, factor));
    let value: f64 = format!("{mantissa}e{}", exponent + power).parse().ok()?;
    Some(value * factor)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_spice_number() {
        for (text, value) in [
            ("1", 1.0),
            ("-2.5", -2.5),
            (".5", 0.5),
            ("1e-3", 1e-3),
            ("1.5E+2", 150.0),
            ("10u", 10e-6),
            ("1ms", 1e-3),
            ("1M", 1e-3),
            ("2Meg", 2e6),
            ("3mil", 3e-6 * 25.4),
            ("100nF", 100e-9),
            ("1s", 1.0),
            ("4e", 4.0),
        ] {
            assert_eq!(parse_spice_number(text), Some(value), "{text}");
        }
        for text in ["", "-", ".", "e3", "$stop", "{tstop}", "1+2", "1.0.0"] {
            assert_eq!(parse_spice_number(text), None, "{text}");
        }
    }

    #[test]
    fn test_spice_number() {
        assert_eq!(spice_number(0.0), "0");
        assert_eq!(spice_number(5.0), "5");
        assert_eq!(spice_number(-1.5), "-1.5");
        assert_eq!(spice_number(0.001), "0.001");
        assert_eq!(spice_number(1e-9), "1e-9");
        assert_eq!(spice_number(2.5e6), "2.5e6");
    }

    #[test]
    #[should_panic(expected = "a SPICE number must be finite: NaN")]
    fn test_spice_number_nan() {
        spice_number(f64::NAN);
    }

    #[test]
    fn test_spice_value() {
        assert_eq!(spice_value('R', "4k7").unwrap(), "4.7k");
        assert_eq!(spice_value('C', "100nF").unwrap(), "100n");
        assert!(spice_value('R', "abc").is_err());
    }
}
