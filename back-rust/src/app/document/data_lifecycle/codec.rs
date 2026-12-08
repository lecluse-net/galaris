use std::{collections::BTreeMap, fmt};

use serde::{
    Deserialize, Deserializer,
    de::{self, MapAccess, Visitor},
};
use serde_json::value::RawValue;

const INVALID: &str = "Dataset requires valid UTF-8 JSON";
const COMPLEX: &str = "Dataset exceeds the depth or item limit";
const FINITE: &str = "Dataset JSON requires finite numbers";
const DUPLICATE: &str = "Dataset JSON contains duplicate object keys";

struct Object<'a>(BTreeMap<String, &'a RawValue>);

impl<'de> Deserialize<'de> for Object<'de> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ObjectVisitor;
        impl<'de> Visitor<'de> for ObjectVisitor {
            type Value = Object<'de>;

            fn expecting(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
                out.write_str("a JSON object without duplicate keys")
            }

            fn visit_map<M: MapAccess<'de>>(self, mut values: M) -> Result<Self::Value, M::Error> {
                let mut result = BTreeMap::new();
                while let Some((key, value)) = values.next_entry::<String, &RawValue>()? {
                    if result.insert(key, value).is_some() {
                        return Err(de::Error::custom(DUPLICATE));
                    }
                    if result.len() > 20_000 {
                        return Err(de::Error::custom(COMPLEX));
                    }
                }
                Ok(Object(result))
            }
        }

        deserializer.deserialize_map(ObjectVisitor)
    }
}

pub(super) fn validate(source: &str) -> Result<(), &'static str> {
    let node: &RawValue = serde_json::from_str(source).map_err(|_| INVALID)?;
    let mut count = 0;
    visit(node, 0, &mut count)
}

fn visit(node: &RawValue, depth: usize, count: &mut usize) -> Result<(), &'static str> {
    *count += 1;
    if depth > 32 || *count > 20_000 {
        return Err(COMPLEX);
    }
    let raw = node.get();
    match raw.as_bytes().first() {
        Some(b'{') => {
            let Object(children) = serde_json::from_str::<Object<'_>>(raw).map_err(|error| {
                let detail = error.to_string();
                if detail.starts_with(DUPLICATE) {
                    DUPLICATE
                } else if detail.starts_with(COMPLEX) {
                    COMPLEX
                } else {
                    INVALID
                }
            })?;
            for value in children.values() {
                visit(value, depth + 1, count)?;
            }
        }
        Some(b'[') => {
            let children: Vec<&RawValue> = serde_json::from_str(raw).map_err(|_| INVALID)?;
            for value in children {
                visit(value, depth + 1, count)?;
            }
        }
        Some(b'"') => {
            // Validate Unicode escapes rather than only skipping the lexical string.
            serde_json::from_str::<String>(raw).map_err(|_| INVALID)?;
        }
        Some(b'-' | b'0'..=b'9') if raw.contains(['.', 'e', 'E']) => {
            if !raw.parse::<f64>().is_ok_and(f64::is_finite) {
                return Err(FINITE);
            }
        }
        _ => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_free_roots_and_exact_numbers_without_interpreting_private_keys() {
        for value in [
            "null",
            "false",
            "99999999999999999999999999999999999999",
            r#"{"$serde_json::private::Number":"not a numeric marker"}"#,
            " \r\n [ -0.0, \"é\" ]\r\n",
        ] {
            assert_eq!(validate(value), Ok(()), "{value}");
        }
        assert_eq!(validate(r#"{"a":1,"\u0061":null}"#), Err(DUPLICATE));
        assert_eq!(validate("1e350"), Err(FINITE));
        assert!(validate("Infinity").is_err());
        assert_eq!(
            validate(&format!("{}0{}", "[".repeat(33), "]".repeat(33))),
            Err(COMPLEX)
        );
        assert_eq!(
            validate(&format!("[{}0]", "0,".repeat(19_999))),
            Err(COMPLEX)
        );
    }
}
