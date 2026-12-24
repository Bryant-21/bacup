//! `json.dumps` output as Python writes it (default separators, `ensure_ascii`, float `repr`),
//! so database text columns stay byte-identical to the ones the Python indexer wrote.

/// Python `repr(float)` for a finite value.
pub fn float_repr(x: f64) -> String {
    if x == 0.0 {
        return if x.is_sign_negative() { "-0.0".into() } else { "0.0".into() };
    }
    let sci = format!("{x:e}");
    let (mantissa, exp) = sci.split_once('e').unwrap();
    let exp: i32 = exp.parse().unwrap();
    let negative = mantissa.starts_with('-');
    let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    let sign = if negative { "-" } else { "" };
    if (-4..16).contains(&exp) {
        let point = exp + 1;
        let body = if point <= 0 {
            format!("0.{}{digits}", "0".repeat((-point) as usize))
        } else if point as usize >= digits.len() {
            format!("{digits}{}.0", "0".repeat(point as usize - digits.len()))
        } else {
            format!("{}.{}", &digits[..point as usize], &digits[point as usize..])
        };
        format!("{sign}{body}")
    } else {
        let frac = if digits.len() > 1 { format!(".{}", &digits[1..]) } else { String::new() };
        let exp_sign = if exp < 0 { '-' } else { '+' };
        format!("{sign}{}{frac}e{exp_sign}{:02}", &digits[..1], exp.abs())
    }
}

/// An f32 the way a Python float built from its shortest decimal form prints.
pub fn f32_repr(x: f32) -> String {
    float_repr(f32_as_f64(x))
}

pub fn f32_as_f64(x: f32) -> f64 {
    format!("{x}").parse().unwrap_or(f64::from(x))
}

pub fn string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 || (c as u32) > 0x7f => {
                let mut buf = [0u16; 2];
                for unit in c.encode_utf16(&mut buf) {
                    out.push_str(&format!("\\u{unit:04x}"));
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

pub fn list<T>(items: &[T], each: impl Fn(&T) -> String) -> String {
    format!("[{}]", items.iter().map(each).collect::<Vec<_>>().join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn floats_follow_python_repr() {
        assert_eq!(float_repr(1.5e-5), "1.5e-05");
        assert_eq!(float_repr(5e-6), "5e-06");
        assert_eq!(float_repr(0.0001), "0.0001");
        assert_eq!(float_repr(134.86104), "134.86104");
        assert_eq!(float_repr(1.0), "1.0");
        assert_eq!(float_repr(-7.962228), "-7.962228");
        assert_eq!(float_repr(1e16), "1e+16");
        assert_eq!(float_repr(123456789012345680.0), "1.2345678901234568e+17");
        assert_eq!(float_repr(100.0), "100.0");
        assert_eq!(f32_repr(0.1), "0.1");
    }

    #[test]
    fn strings_escape_non_ascii() {
        assert_eq!(string("a\"b\u{e9}"), "\"a\\\"b\\u00e9\"");
        assert_eq!(string("\u{1f600}"), "\"\\ud83d\\ude00\"");
    }
}
