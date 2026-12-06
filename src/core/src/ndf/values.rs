use crate::{Diagnostic, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Scalar {
    pub kind: String,
    pub value: Value,
    pub raw: String,
}

pub fn strip_comments(source: &str) -> String {
    let bytes = source.as_bytes();
    let mut result = String::with_capacity(source.len());
    let mut at = 0;
    let mut quote = None;
    while at < bytes.len() {
        let ch = source[at..].chars().next().unwrap();
        if let Some(delimiter) = quote {
            result.push(ch);
            at += ch.len_utf8();
            if ch == '\\' {
                if let Some(next) = source[at..].chars().next() {
                    result.push(next);
                    at += next.len_utf8();
                }
            } else if ch == delimiter {
                quote = None;
            }
            continue;
        }
        if matches!(ch, '\'' | '"') {
            quote = Some(ch);
            result.push(ch);
            at += 1;
        } else if bytes[at..].starts_with(b"//") {
            at = source[at..].find('\n').map_or(source.len(), |n| at + n);
        } else if bytes[at..].starts_with(b"/*") {
            let end = source[at + 2..]
                .find("*/")
                .map_or(source.len(), |n| at + n + 4);
            for ch in source[at..end].chars() {
                if ch == '\n' {
                    result.push('\n');
                }
            }
            result.push(' ');
            at = end;
        } else {
            result.push(ch);
            at += ch.len_utf8();
        }
    }
    result
}
pub fn is_nil(source: &str) -> bool {
    strip_comments(source).trim().eq_ignore_ascii_case("nil")
}

pub fn parse_scalar(source: &str) -> Scalar {
    let raw = source.trim().to_owned();
    let code = strip_comments(&raw);
    let code = code.trim();
    let (kind, value) = if code.eq_ignore_ascii_case("true") || code.eq_ignore_ascii_case("false") {
        ("bool", json!(code.eq_ignore_ascii_case("true")))
    } else if let Some(value) = unquote(code) {
        ("string", Value::String(value))
    } else if let Some(hex) = code
        .strip_prefix("0x")
        .or_else(|| code.strip_prefix("0X"))
        .and_then(|digits| i64::from_str_radix(digits, 16).ok())
    {
        if hex.unsigned_abs() <= 9_007_199_254_740_991 {
            ("int", json!(hex))
        } else {
            ("raw", Value::String(raw.clone()))
        }
    } else if let Ok(value) = code.parse::<i64>() {
        if value.unsigned_abs() <= 9_007_199_254_740_991 {
            ("int", json!(value))
        } else {
            ("raw", Value::String(raw.clone()))
        }
    } else if let Ok(value) = code.parse::<f64>() {
        if value.is_finite() && code.contains(['.', 'e', 'E']) {
            ("float", json!(value))
        } else {
            ("raw", Value::String(raw.clone()))
        }
    } else if is_valid_reference(code) || token_like(code) {
        ("reference", Value::String(code.into()))
    } else {
        ("raw", Value::String(raw.clone()))
    };
    Scalar {
        kind: kind.into(),
        value,
        raw,
    }
}
pub fn unquote(value: &str) -> Option<String> {
    let quote = value.chars().next()?;
    if !matches!(quote, '\'' | '"') || !value.ends_with(quote) || value.len() < 2 {
        return None;
    }
    let mut out = String::new();
    let mut chars = value[1..value.len() - 1].chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == quote {
            return None;
        }
        if ch == '\\' {
            match chars.peek().copied() {
                None => return None,
                Some('\'' | '"' | '\\') => out.push(chars.next().unwrap()),
                Some(_) => out.push(ch),
            }
        } else {
            out.push(ch);
        }
    }
    Some(out)
}
pub fn format_value(value: &Value) -> Result<String> {
    match value {
        Value::Object(map) if map.len() == 1 && map.contains_key("$raw") => {
            let raw = &map["$raw"];
            if raw.is_null() || raw.is_array() || raw.is_object() {
                return Err(Diagnostic::new(
                    "ConfigError",
                    crate::messages::text(
                        "ndf.values.format_value.raw_requires_text_a_number_or_a",
                    ),
                    crate::messages::text(
                        "ndf.values.format_value.join_structured_parts_into_an_ndf_string",
                    ),
                ));
            }
            Ok(strip_comments(&crate::templates::stringify(raw)))
        }
        Value::Object(map) if map.len() == 1 && map.contains_key("$string") => {
            map["$string"].as_str().map(quote).ok_or_else(|| {
                Diagnostic::new(
                    "ConfigError",
                    crate::messages::text("ndf.values.format_value.string_requires_text"),
                    crate::messages::text("ndf.values.format_value.supply_a_string_value"),
                )
            })
        }
        Value::Null => Ok("Nil".into()),
        Value::Bool(value) => Ok(if *value { "True" } else { "False" }.into()),
        Value::Number(_) => Ok(crate::templates::stringify(value)),
        Value::String(value) => Ok(
            if is_valid_reference(value) || token_like(value) || is_generated_block(value) {
                value.clone()
            } else {
                quote(value)
            },
        ),
        Value::Array(values) => Ok(format!(
            "[{}]",
            values
                .iter()
                .map(format_value)
                .collect::<Result<Vec<_>>>()?
                .join(", ")
        )),
        Value::Object(values) => {
            let mut lines = Vec::with_capacity(values.len());
            for (key, value) in values {
                if !is_identifier(key) {
                    return Err(Diagnostic::new(
                        "ConfigError",
                        crate::messages::text("ndf.parser.identifier.expected_an_ndf_name"),
                        crate::messages::text(
                            "ndf.parser.identifier.supply_a_member_declaration_or_parameter_name",
                        ),
                    ));
                }
                lines.push(format!("    {key} = {}", format_value(value)?));
            }
            Ok(format!("(\n{}\n)", lines.join("\n")))
        }
    }
}
pub fn quote(value: &str) -> String {
    let delimiter = if value.contains('\'') && !value.contains('"') {
        '"'
    } else {
        '\''
    };
    let escaped = value
        .replace('\\', "\\\\")
        .replace(delimiter, &format!("\\{delimiter}"));
    format!("{delimiter}{escaped}{delimiter}")
}
fn is_identifier(value: &str) -> bool {
    let mut bytes = value.bytes();
    bytes
        .next()
        .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}
fn is_valid_reference(value: &str) -> bool {
    if value.starts_with("GUID") {
        return super::lexer::guid_end(value, 0) == Some(value.len());
    }
    let Some(rest) = value
        .strip_prefix("~/")
        .or_else(|| value.strip_prefix("$/"))
    else {
        return false;
    };
    !rest.is_empty()
        && !value.contains("//")
        && !value.contains("/*")
        && rest
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_/@.-".contains(&b))
}
fn is_generated_block(value: &str) -> bool {
    value.starts_with("// YMB GENERATED BLOCK START | ")
        && crate::generated::regions(value)
            .is_ok_and(|regions| regions.len() == 1 && regions[0].full == (0..value.len()))
}
fn token_like(value: &str) -> bool {
    if value.is_empty() || value.contains("//") || value.contains("/*") {
        return false;
    }
    if value.contains('/') && value.contains('.') {
        return false;
    }
    if value.contains('/') {
        value.split('/').all(is_identifier)
    } else if value.contains('.') {
        value.split('.').all(is_identifier)
    } else {
        is_identifier(value)
    }
}

pub fn parse_list(source: &str) -> Result<Vec<Scalar>> {
    Ok(super::read::entries(source)?
        .iter()
        .map(|entry| parse_scalar(entry.text))
        .collect())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scalar_kinds_comments_and_escaping() {
        for (source, kind, value) in [
            ("10 // original", "int", json!(10)),
            ("10.0", "float", json!(10.0)),
            ("True", "bool", json!(true)),
            ("'a\\\\b'", "string", json!("a\\b")),
            ("~/Root/Value", "reference", json!("~/Root/Value")),
        ] {
            let parsed = parse_scalar(source);
            assert_eq!(parsed.kind, kind);
            assert_eq!(parsed.value, value);
        }
        let value = "quote' and slash\\";
        assert_eq!(unquote(&quote(value)).unwrap(), value);
        assert!(format_value(&json!({"$raw":[1]})).is_err());
        assert_eq!(
            strip_comments("'// not comment' /* comment */ X"),
            "'// not comment'   X"
        );
    }

    #[test]
    fn whole_numeric_values_keep_reference_spelling_and_explicit_decimals() {
        for (value, expected) in [
            (json!(0.0), "0"),
            (json!(-0.0), "0"),
            (json!(2.0), "2"),
            (json!(1.25), "1.25"),
        ] {
            assert_eq!(format_value(&value).unwrap(), expected);
            assert_eq!(crate::templates::stringify(&value), expected);
            assert_eq!(format_value(&json!({"$raw":value})).unwrap(), expected);
        }
        assert_eq!(format_value(&json!({"$raw":"2.0"})).unwrap(), "2.0");
        let decimal = crate::templates::resolve(&json!("${decimal(2)}"), &json!({})).unwrap();
        assert_eq!(format_value(&json!({"$raw":decimal})).unwrap(), "2.0");
    }

    #[test]
    fn nil_check_ignores_comments_and_case() {
        assert!(is_nil("nil"));
        assert!(is_nil("  NIL // none "));
        assert!(is_nil("/* comment */ Nil"));
        assert!(!is_nil("~/Missile_A"));
        assert!(!is_nil(""));
    }

    #[test]
    fn format_value_quotes_non_token_strings_and_leading_slash_paths() {
        for raw in ["/Root/Unit", "v1.0", "Foo.", "Foo..Bar", "Foo/", "Foo/123"] {
            let formatted = format_value(&json!(raw)).unwrap();
            assert!(
                formatted.starts_with('\'') && formatted.ends_with('\''),
                "expected {raw} to be quoted, got {formatted}"
            );
            assert!(super::super::validate(&format!("X is T(Val = {formatted})")).is_ok());
        }
        for unquoted in ["Factory/Tanks", "~/Root/Unit", "$/GFX/Unit/A", "Obj.Field"] {
            assert_eq!(format_value(&json!(unquoted)).unwrap(), unquoted);
        }
    }
}
