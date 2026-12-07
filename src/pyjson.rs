//! Python-compatible serialization of JSON values: `json.dumps` (separators, `indent`, `ensure_ascii`,
//! `sort_keys`, float repr) and `repr()` / `str()` of decoded JSON, plus Python's truthiness and
//! `int()` / `float()` / `list()` coercions. Torsyn's files and texts were written by these Python
//! functions, so byte-identical output keeps diffs of existing libraries and hook outputs small.

use serde_json::{Map, Number, Value};

use crate::error::{Error, Result};

/// `json.dumps(v)` with Python's defaults: `", "` and `": "` separators, ASCII only.
pub fn dumps(v: &Value) -> String {
    dumps_opts(v, None, true, false)
}

/// `json.dumps(v, ensure_ascii=False)`.
pub fn dumps_utf8(v: &Value) -> String {
    dumps_opts(v, None, false, false)
}

/// `json.dumps(v, indent=indent, ensure_ascii=..., sort_keys=...)`.
pub fn dumps_opts(v: &Value, indent: Option<usize>, ensure_ascii: bool, sort_keys: bool) -> String {
    let mut out = String::new();
    write_value(&mut out, v, indent, ensure_ascii, sort_keys, 0);
    out
}

fn newline_indent(out: &mut String, indent: usize, level: usize) {
    out.push('\n');
    for _ in 0..indent * level {
        out.push(' ');
    }
}

fn write_value(
    out: &mut String,
    v: &Value,
    indent: Option<usize>,
    ascii: bool,
    sort: bool,
    level: usize,
) {
    match v {
        Value::Null => out.push_str("null"),
        Value::Bool(true) => out.push_str("true"),
        Value::Bool(false) => out.push_str("false"),
        Value::Number(n) => out.push_str(&number_json(n)),
        Value::String(s) => write_str(out, s, ascii),
        Value::Array(items) => {
            if items.is_empty() {
                out.push_str("[]");
                return;
            }
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push_str(if indent.is_some() { "," } else { ", " });
                }
                if let Some(ind) = indent {
                    newline_indent(out, ind, level + 1);
                }
                write_value(out, item, indent, ascii, sort, level + 1);
            }
            if let Some(ind) = indent {
                newline_indent(out, ind, level);
            }
            out.push(']');
        }
        Value::Object(map) => {
            if map.is_empty() {
                out.push_str("{}");
                return;
            }
            out.push('{');
            let mut entries: Vec<(&String, &Value)> = map.iter().collect();
            if sort {
                entries.sort_by(|a, b| a.0.cmp(b.0));
            }
            for (i, (k, item)) in entries.into_iter().enumerate() {
                if i > 0 {
                    out.push_str(if indent.is_some() { "," } else { ", " });
                }
                if let Some(ind) = indent {
                    newline_indent(out, ind, level + 1);
                }
                write_str(out, k, ascii);
                out.push_str(": ");
                write_value(out, item, indent, ascii, sort, level + 1);
            }
            if let Some(ind) = indent {
                newline_indent(out, ind, level);
            }
            out.push('}');
        }
    }
}

fn push_u_escape(out: &mut String, unit: u32) {
    out.push_str(&format!("\\u{:04x}", unit));
}

/// A JSON string literal as Python's encoder writes it.
pub fn write_str(out: &mut String, s: &str, ensure_ascii: bool) {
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
            c if (c as u32) < 0x20 => push_u_escape(out, c as u32),
            c if ensure_ascii && (c as u32) > 0x7e => {
                let mut buf = [0u16; 2];
                for unit in c.encode_utf16(&mut buf) {
                    push_u_escape(out, *unit as u32);
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn number_json(n: &Number) -> String {
    if n.is_f64() {
        match n.as_f64() {
            Some(f) if f.is_nan() => "NaN".to_string(),
            Some(f) if f.is_infinite() => {
                (if f > 0.0 { "Infinity" } else { "-Infinity" }).to_string()
            }
            Some(f) => float_repr(f),
            None => n.to_string(),
        }
    } else {
        n.to_string()
    }
}

/// `repr(float)`: the shortest round-trip digits, scientific below 1e-4 and from 1e16.
pub fn float_repr(f: f64) -> String {
    if f.is_nan() {
        return "nan".into();
    }
    if f.is_infinite() {
        return if f > 0.0 { "inf".into() } else { "-inf".into() };
    }
    let sci = format!("{:e}", f.abs());
    let (mant, exp) = sci.split_once('e').unwrap_or((sci.as_str(), "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    let digits: String = mant.chars().filter(|c| c.is_ascii_digit()).collect();
    let sign = if f.is_sign_negative() { "-" } else { "" };
    if (-4..16).contains(&exp) {
        let body = if exp >= 0 {
            let int_len = exp as usize + 1;
            if digits.len() <= int_len {
                format!("{}{}.0", digits, "0".repeat(int_len - digits.len()))
            } else {
                format!("{}.{}", &digits[..int_len], &digits[int_len..])
            }
        } else {
            format!("0.{}{}", "0".repeat((-exp - 1) as usize), digits)
        };
        format!("{sign}{body}")
    } else {
        let m = if digits.len() > 1 {
            format!("{}.{}", &digits[..1], &digits[1..])
        } else {
            digits
        };
        let esign = if exp < 0 { '-' } else { '+' };
        format!("{sign}{m}e{esign}{:02}", exp.abs())
    }
}

/// `f"{x:.{p}f}"`.
pub fn fmt_fixed(x: f64, precision: usize) -> String {
    format!("{:.*}", precision, x)
}

fn printable(c: char) -> bool {
    let u = c as u32;
    if c.is_control() {
        return false;
    }
    !matches!(u,
        0xa0 | 0xad | 0x600..=0x605 | 0x61c | 0x6dd | 0x70f | 0x1680 | 0x180e | 0x2000..=0x200f
        | 0x2028..=0x202f | 0x205f..=0x206f | 0x3000 | 0xd800..=0xdfff | 0xe000..=0xf8ff
        | 0xfeff | 0xfff9..=0xfffb | 0xf0000..)
}

/// `repr(str)`.
pub fn repr_str(s: &str) -> String {
    let quote = if s.contains('\'') && !s.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::with_capacity(s.len() + 2);
    out.push(quote);
    for c in s.chars() {
        match c {
            c if c == quote || c == '\\' => {
                out.push('\\');
                out.push(c);
            }
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            c if (c as u32) < 0x20 || c as u32 == 0x7f => {
                out.push_str(&format!("\\x{:02x}", c as u32))
            }
            c if c.is_ascii() || printable(c) => out.push(c),
            c => {
                let u = c as u32;
                if u <= 0xff {
                    out.push_str(&format!("\\x{:02x}", u));
                } else if u <= 0xffff {
                    out.push_str(&format!("\\u{:04x}", u));
                } else {
                    out.push_str(&format!("\\U{:08x}", u));
                }
            }
        }
    }
    out.push(quote);
    out
}

/// `repr()` of a decoded JSON value (None, True, 'text', [..], {..}).
pub fn repr(v: &Value) -> String {
    match v {
        Value::Null => "None".into(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::Number(n) => match (n.is_f64(), n.as_f64()) {
            (true, Some(f)) => float_repr(f),
            _ => n.to_string(),
        },
        Value::String(s) => repr_str(s),
        Value::Array(items) => format!(
            "[{}]",
            items.iter().map(repr).collect::<Vec<_>>().join(", ")
        ),
        Value::Object(map) => format!(
            "{{{}}}",
            map.iter()
                .map(|(k, v)| format!("{}: {}", repr_str(k), repr(v)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

/// `repr()` of a list of strings.
pub fn repr_list<S: AsRef<str>>(items: &[S]) -> String {
    format!(
        "[{}]",
        items
            .iter()
            .map(|s| repr_str(s.as_ref()))
            .collect::<Vec<_>>()
            .join(", ")
    )
}

/// `str()` of a decoded JSON value: text as is, everything else as its repr.
pub fn py_str(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => repr(other),
    }
}

/// `str(x or "")`.
pub fn str_or_empty(v: Option<&Value>) -> String {
    match v {
        Some(v) if truthy(v) => py_str(v),
        _ => String::new(),
    }
}

/// Python truthiness.
pub fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().map(|f| f != 0.0).unwrap_or(true),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

/// `d.get(key)` that treats a missing key and a non-dict the same.
pub fn get<'a>(v: &'a Value, key: &str) -> Option<&'a Value> {
    v.as_object().and_then(|m| m.get(key))
}

/// `(d.get(key) or default)`-style lookup: the value when truthy.
pub fn get_truthy<'a>(v: &'a Value, key: &str) -> Option<&'a Value> {
    get(v, key).filter(|x| truthy(x))
}

pub fn type_name(v: &Value) -> &'static str {
    match v {
        Value::Null => "NoneType",
        Value::Bool(_) => "bool",
        Value::Number(n) if n.is_f64() => "float",
        Value::Number(_) => "int",
        Value::String(_) => "str",
        Value::Array(_) => "list",
        Value::Object(_) => "dict",
    }
}

pub fn parse_py_int(s: &str) -> Option<i64> {
    let t = crate::pytext::strip(s);
    let (neg, digits) = match t.as_bytes().first() {
        Some(b'-') => (true, &t[1..]),
        Some(b'+') => (false, &t[1..]),
        _ => (false, t),
    };
    if digits.is_empty()
        || digits.starts_with('_')
        || digits.ends_with('_')
        || digits.contains("__")
    {
        return None;
    }
    let clean: String = digits.chars().filter(|c| *c != '_').collect();
    if !clean.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let n: i64 = clean.parse().ok()?;
    Some(if neg { -n } else { n })
}

/// `int(x)`.
pub fn py_int(v: &Value) -> Result<i64> {
    match v {
        Value::Bool(b) => Ok(*b as i64),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Ok(i)
            } else if let Some(f) = n.as_f64() {
                if f.is_finite() {
                    Ok(f.trunc() as i64)
                } else {
                    Err(Error::new(
                        "OverflowError",
                        "cannot convert float infinity to integer",
                    ))
                }
            } else {
                Err(Error::new("OverflowError", "int too large"))
            }
        }
        Value::String(s) => parse_py_int(s).ok_or_else(|| {
            Error::value(format!(
                "invalid literal for int() with base 10: {}",
                repr_str(s)
            ))
        }),
        other => Err(Error::type_error(format!(
            "int() argument must be a string, a bytes-like object or a real number, not '{}'",
            type_name(other)
        ))),
    }
}

/// `float(text)`.
pub fn parse_py_float(s: &str) -> Option<f64> {
    let t = crate::pytext::strip(s);
    let lower = t.to_ascii_lowercase();
    let body = lower.trim_start_matches(['+', '-']);
    let neg = lower.starts_with('-');
    let special = match body {
        "inf" | "infinity" => Some(f64::INFINITY),
        "nan" => Some(f64::NAN),
        _ => None,
    };
    if let Some(f) = special {
        if lower.len() - body.len() <= 1 {
            return Some(if neg { -f } else { f });
        }
        return None;
    }
    if t.contains("__") || t.starts_with('_') || t.ends_with('_') {
        return None;
    }
    let clean: String = t.chars().filter(|c| *c != '_').collect();
    if clean.is_empty()
        || !clean
            .chars()
            .all(|c| c.is_ascii_digit() || "+-.eE".contains(c))
    {
        return None;
    }
    clean.parse().ok()
}

/// `float(x)`.
pub fn py_float(v: &Value) -> Result<f64> {
    match v {
        Value::Bool(b) => Ok(*b as i64 as f64),
        Value::Number(n) => n.as_f64().ok_or_else(|| Error::value("bad number")),
        Value::String(s) => parse_py_float(s).ok_or_else(|| {
            Error::value(format!(
                "could not convert string to float: {}",
                repr_str(s)
            ))
        }),
        other => Err(Error::type_error(format!(
            "float() argument must be a string or a real number, not '{}'",
            type_name(other)
        ))),
    }
}

/// `list(x)`: a list's items, a string's characters, a dict's keys.
pub fn py_list(v: &Value) -> Result<Vec<Value>> {
    match v {
        Value::Array(a) => Ok(a.clone()),
        Value::String(s) => Ok(s.chars().map(|c| Value::String(c.to_string())).collect()),
        Value::Object(m) => Ok(m.keys().map(|k| Value::String(k.clone())).collect()),
        other => Err(Error::type_error(format!(
            "'{}' object is not iterable",
            type_name(other)
        ))),
    }
}

/// A float as a JSON number (Python always writes floats with a fraction or exponent).
pub fn float_value(f: f64) -> Value {
    Number::from_f64(f)
        .map(Value::Number)
        .unwrap_or(Value::Null)
}

/// A JSON object from (key, value) pairs, in order.
pub fn obj<I: IntoIterator<Item = (&'static str, Value)>>(pairs: I) -> Value {
    let mut m = Map::new();
    for (k, v) in pairs {
        m.insert(k.to_string(), v);
    }
    Value::Object(m)
}

/// Python's `sum()` over floats (3.12+): Neumaier-compensated, starting from the integer 0.
pub fn fsum<I: IntoIterator<Item = f64>>(items: I) -> f64 {
    let mut it = items.into_iter();
    let Some(first) = it.next() else {
        return 0.0;
    };
    let mut f = 0.0 + first;
    let mut c = 0.0;
    for x in it {
        let t = f + x;
        if f.abs() >= x.abs() {
            c += (f - t) + x;
        } else {
            c += (x - t) + f;
        }
        f = t;
    }
    if c != 0.0 && c.is_finite() {
        f += c;
    }
    f
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn floats_like_python() {
        assert_eq!(float_repr(0.5), "0.5");
        assert_eq!(float_repr(1.0), "1.0");
        assert_eq!(float_repr(1e-5), "1e-05");
        assert_eq!(float_repr(0.0001), "0.0001");
        assert_eq!(float_repr(1e16), "1e+16");
        assert_eq!(float_repr(1234567890123456.0), "1234567890123456.0");
        assert_eq!(float_repr(-2.5e-7), "-2.5e-07");
        assert_eq!(float_repr(0.1 + 0.2), "0.30000000000000004");
        assert_eq!(float_repr(100.0), "100.0");
    }

    #[test]
    fn dumps_like_python() {
        let v = json!({"a": [1, 2.0, "é\n"], "b": {}, "c": []});
        let escaped = format!("{}u00e9", '\\');
        assert_eq!(
            dumps(&v),
            format!(r#"{{"a": [1, 2.0, "{escaped}\n"], "b": {{}}, "c": []}}"#)
        );
        assert_eq!(
            dumps_utf8(&v),
            r#"{"a": [1, 2.0, "é\n"], "b": {}, "c": []}"#
        );
        assert_eq!(
            dumps_opts(&v, Some(2), false, false),
            "{\n  \"a\": [\n    1,\n    2.0,\n    \"é\\n\"\n  ],\n  \"b\": {},\n  \"c\": []\n}"
        );
        assert_eq!(repr(&json!(["a'b", null, true])), r#"["a'b", None, True]"#);
        assert_eq!(repr_str("it's \"x\""), r#"'it\'s "x"'"#);
    }
}
