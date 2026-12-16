// SPDX-License-Identifier: Apache-2.0

//! RFC 8785 (JSON Canonicalization Scheme) text for a `serde_json::Value`.
//!
//! The text is the input of the argument hash of a deferred tool call. It must equal the text
//! that any other RFC 8785 implementation gives, so the number text follows the ECMAScript
//! `Number::toString` rules (RFC 8785 section 3.2.2.3). This module uses only `std` and
//! `serde_json`.

use serde_json::Value;

/// The largest integer that an `f64` holds exactly: 2^53.
const MAX_EXACT: u64 = 1 << 53;

/// RFC 8785 text of `value`.
///
/// Object keys sort by UTF-16 code units. A number uses the ECMAScript form. A string uses the
/// minimal escapes. A `Value` cannot hold a NaN or an infinity, so this function cannot fail.
pub fn to_jcs(value: &Value) -> String {
    let mut out = String::new();
    write_value(value, &mut out);
    out
}

/// The number rule: every integer has `|n| <= 2^53`. A float always passes.
///
/// An integer beyond this range does not survive the conversion to `f64` that RFC 8785 needs.
pub fn numbers_survive_f64(value: &Value) -> bool {
    match value {
        Value::Number(n) => {
            if let Some(u) = n.as_u64() {
                u <= MAX_EXACT
            } else if let Some(i) = n.as_i64() {
                i.unsigned_abs() <= MAX_EXACT
            } else {
                true
            }
        }
        Value::Array(items) => items.iter().all(numbers_survive_f64),
        Value::Object(map) => map.values().all(numbers_survive_f64),
        Value::Null | Value::Bool(_) | Value::String(_) => true,
    }
}

fn write_value(value: &Value, out: &mut String) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(true) => out.push_str("true"),
        Value::Bool(false) => out.push_str("false"),
        Value::Number(n) => write_number(n.as_f64().expect("a serde_json number converts to f64 without `arbitrary_precision`"), out),
        Value::String(s) => write_string(s, out),
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_value(item, out);
            }
            out.push(']');
        }
        Value::Object(map) => {
            let mut entries: Vec<(&String, &Value)> = map.iter().collect();
            entries.sort_by(|a, b| a.0.encode_utf16().cmp(b.0.encode_utf16()));
            out.push('{');
            for (index, (key, item)) in entries.into_iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_string(key, out);
                out.push(':');
                write_value(item, out);
            }
            out.push('}');
        }
    }
}

fn write_string(s: &str, out: &mut String) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{8}' => out.push_str("\\b"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\u{c}' => out.push_str("\\f"),
            '\r' => out.push_str("\\r"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

/// ECMAScript `Number::toString` for a finite `f64`.
fn write_number(x: f64, out: &mut String) {
    if x == 0.0 {
        // This also covers `-0.0`.
        out.push('0');
        return;
    }
    if x < 0.0 {
        out.push('-');
    }
    // Rust gives the shortest round-trip digits: `d.ddde<exp>`.
    let sci = format!("{:e}", x.abs());
    let (mantissa, exp) = sci.split_once('e').expect("`{:e}` always writes an exponent");
    let exp: i32 = exp.parse().expect("the `{:e}` exponent is an integer");
    let digits: String = mantissa.chars().filter(|c| *c != '.').collect();
    let digits = even_on_a_tie(x.abs(), digits, exp);
    let k = digits.len() as i32;
    // `n` is the position of the decimal point, as in the ECMAScript algorithm.
    let n = exp + 1;
    if k <= n && n <= 21 {
        out.push_str(&digits);
        out.push_str(&"0".repeat((n - k) as usize));
    } else if 0 < n && n <= 21 {
        out.push_str(&digits[..n as usize]);
        out.push('.');
        out.push_str(&digits[n as usize..]);
    } else if -6 < n && n <= 0 {
        out.push_str("0.");
        out.push_str(&"0".repeat((-n) as usize));
        out.push_str(&digits);
    } else {
        out.push_str(&digits[..1]);
        if k > 1 {
            out.push('.');
            out.push_str(&digits[1..]);
        }
        out.push('e');
        out.push(if exp < 0 { '-' } else { '+' });
        out.push_str(&exp.abs().to_string());
    }
}

/// Rust rounds an exact tie between two shortest digit strings up. ECMAScript `Number::toString`
/// (and so RFC 8785) takes the even final digit. `digits` and `exp` are the shortest form of the
/// positive `x`. When the last digit is odd, the value is exactly half way to the next lower
/// digit string, and that string also reads back as `x`, this returns the lower string.
fn even_on_a_tie(x: f64, digits: String, exp: i32) -> String {
    let last = digits.as_bytes()[digits.len() - 1];
    if (last - b'0').is_multiple_of(2) {
        return digits;
    }
    // An odd digit is at least 1, so the decrement does not borrow.
    let mut lower = digits[..digits.len() - 1].to_owned();
    lower.push(char::from(last - 1));
    // The exact decimal value of `x`. An `f64` has at most 767 significant digits, and Rust
    // writes a fixed precision exactly.
    let exact = format!("{x:.800e}");
    let (exact_mantissa, exact_exp) = exact.split_once('e').expect("`{:e}` always writes an exponent");
    let exact_exp: i32 = exact_exp.parse().expect("the `{:e}` exponent is an integer");
    let exact_digits: String = exact_mantissa.chars().filter(|c| *c != '.').collect();
    let exact_digits = exact_digits.trim_end_matches('0');
    let midpoint = format!("{lower}5");
    if exact_exp != exp || exact_digits != midpoint {
        return digits;
    }
    let lower_text = format!("{}.{}e{exp}", &lower[..1], &lower[1..]);
    if lower_text.parse::<f64>() == Ok(x) { lower } else { digits }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// `serde_json` without `float_roundtrip` can misparse a long float, so the test parses the
    /// text with `f64::from_str` and builds the `Value` from the exact `f64`.
    fn num(text: &str) -> String {
        let x: f64 = text.parse().expect("valid number");
        to_jcs(&Value::from(x))
    }

    #[test]
    fn numbers_use_the_ecmascript_form() {
        let table = [
            ("0", "0"),
            ("-0.0", "0"),
            ("1e21", "1e+21"),
            ("1e20", "100000000000000000000"),
            ("1e-7", "1e-7"),
            ("1e-6", "0.000001"),
            ("5e-324", "5e-324"),
            ("1.7976931348623157e308", "1.7976931348623157e+308"),
            ("9007199254740992", "9007199254740992"),
            ("-1.5", "-1.5"),
            ("0.1", "0.1"),
            ("123456789012345680000", "123456789012345680000"),
            ("333333333.3333333", "333333333.3333333"),
            ("1.5e300", "1.5e+300"),
            ("123.456", "123.456"),
            ("4.5", "4.5"),
            ("2e-3", "0.002"),
            ("1e23", "1e+23"),
            // Exact ties: the even final digit wins (RFC 8785 Appendix B).
            ("1424953923781206.25", "1424953923781206.2"),
            ("1234567890123456.25", "1234567890123456.2"),
        ];
        for (input, expected) in table {
            assert_eq!(num(input), expected, "input {input}");
        }
    }

    /// RFC 8785 Appendix B and ECMAScript `Number::toString`: when two shortest digit strings
    /// are equally close to the value, the even final digit wins.
    #[test]
    fn an_exact_tie_takes_the_even_digit() {
        // The values are exact in `f64`. The text form keeps clippy's float-precision lint quiet.
        let exact = |text: &str| text.parse::<f64>().expect("a number");
        let table = [
            // The RFC 8785 Appendix B vector: the value is exactly 1424953923781206.25.
            (f64::from_bits(0x4314_3ff3_c1cb_0959), "1424953923781206.2"),
            (exact("1234567890123456.25"), "1234567890123456.2"),
            // 2^50 + 0.25: the tie of `.2` and `.3`.
            (exact("1125899906842624.25"), "1125899906842624.2"),
            // A tie whose even digit is the upper one stays as it is.
            (exact("1424953923781206.75"), "1424953923781206.8"),
            (exact("-1424953923781206.25"), "-1424953923781206.2"),
        ];
        assert_eq!(table[0].0, exact("1424953923781206.25"), "the RFC vector is exactly .25");
        for (x, expected) in table {
            let text = to_jcs(&Value::from(x));
            assert_eq!(text, expected, "bits {:#x}", x.to_bits());
            assert_eq!(text.parse::<f64>().expect("a number"), x, "{text} reads back");
        }
    }

    /// The tie rule never changes a value: every number text reads back as the same `f64`.
    #[test]
    fn every_number_text_reads_back() {
        let mut state: u64 = 0x9e37_79b9_7f4a_7c15;
        for _ in 0..50_000 {
            state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            let x = f64::from_bits(state);
            if !x.is_finite() {
                continue;
            }
            let text = to_jcs(&Value::from(x));
            assert_eq!(text.parse::<f64>().expect("a number"), x, "bits {:#x}", x.to_bits());
        }
    }

    #[test]
    fn integers_convert_through_f64() {
        assert_eq!(to_jcs(&json!(9_007_199_254_740_992_u64)), "9007199254740992");
        assert_eq!(to_jcs(&json!(-42_i64)), "-42");
        assert_eq!(to_jcs(&json!(u64::MAX)), "18446744073709552000");
    }

    #[test]
    fn keys_sort_by_utf16_code_units() {
        let mut map = serde_json::Map::new();
        for key in ["\u{20ac}", "\r", "\u{fb33}", "1", "\u{1f600}", "\u{80}", "ö"] {
            map.insert(key.to_string(), Value::Null);
        }
        let text = to_jcs(&Value::Object(map));
        let expected = "{\"\\r\":null,\"1\":null,\"\u{80}\":null,\"ö\":null,\"\u{20ac}\":null,\
             \"\u{1f600}\":null,\"\u{fb33}\":null}";
        assert_eq!(text, expected);
    }

    #[test]
    fn strings_use_minimal_escapes() {
        let value = Value::String("\u{0}\u{1f}\"\\/\u{7f}é".to_string());
        assert_eq!(to_jcs(&value), "\"\\u0000\\u001f\\\"\\\\/\u{7f}é\"");
        let short = Value::String("\u{8}\t\n\u{c}\r".to_string());
        assert_eq!(to_jcs(&short), "\"\\b\\t\\n\\f\\r\"");
    }

    #[test]
    fn two_key_orders_give_one_text() {
        let a = json!({"b": 1, "a": [true, null]});
        let b = json!({"a": [true, null], "b": 1});
        assert_eq!(to_jcs(&a), "{\"a\":[true,null],\"b\":1}");
        assert_eq!(to_jcs(&a), to_jcs(&b));
    }

    #[test]
    fn the_number_rule_holds_at_2_pow_53() {
        let check = |text: &str| numbers_survive_f64(&serde_json::from_str(text).unwrap());
        assert!(check("9007199254740992"));
        assert!(!check("9007199254740993"));
        assert!(!check("-9007199254740993"));
        assert!(check("-9007199254740992"));
        assert!(check("1e300"));
        assert!(check("1.5"));
        assert!(!check("[1, {\"a\": [9007199254740993]}]"));
    }
}
