use std::{collections::BTreeSet, fmt};

use serde::{
    Deserialize, Deserializer,
    de::{self, MapAccess, SeqAccess, Visitor},
};
use serde_json::value::RawValue;

const INVALID: &str = "Dataset requires valid UTF-8 JSON";
const COMPLEX: &str = "Dataset exceeds the depth or item limit";
const FINITE: &str = "Dataset JSON requires finite numbers";
const DUPLICATE: &str = "Dataset JSON contains duplicate object keys";
const INTEGER_LIMIT: &str = "Exceeds the limit (4300 digits) for integer string conversion";
const MAX_ITEMS: usize = 20_000;

pub(super) struct Object<'a>(pub(super) Vec<(String, &'a RawValue)>);

impl<'de> Deserialize<'de> for Object<'de> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ObjectVisitor;
        impl<'de> Visitor<'de> for ObjectVisitor {
            type Value = Object<'de>;

            fn expecting(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
                out.write_str("a JSON object without duplicate keys")
            }

            fn visit_map<M: MapAccess<'de>>(self, mut values: M) -> Result<Self::Value, M::Error> {
                let mut result = Vec::new();
                let mut keys = BTreeSet::new();
                while let Some((key, value)) = values.next_entry::<String, &RawValue>()? {
                    if !keys.insert(key.clone()) {
                        return Err(de::Error::custom(DUPLICATE));
                    }
                    result.push((key, value));
                    if result.len() > MAX_ITEMS {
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

// Traverse one element at a time. A large array of small values must not
// allocate a vector of every single item before enforcing the shared limit.
struct Array<'a> {
    depth: usize,
    count: &'a mut usize,
}

impl<'de> Visitor<'de> for Array<'_> {
    type Value = ();

    fn expecting(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str("a JSON array")
    }

    fn visit_seq<S: SeqAccess<'de>>(self, mut values: S) -> Result<(), S::Error> {
        while let Some(value) = values.next_element::<&RawValue>()? {
            visit(value, self.depth + 1, self.count).map_err(de::Error::custom)?;
        }
        Ok(())
    }
}

fn validation_error(error: serde_json::Error) -> &'static str {
    let detail = error.to_string();
    [DUPLICATE, COMPLEX, FINITE, INTEGER_LIMIT]
        .into_iter()
        .find(|message| detail.starts_with(*message))
        .unwrap_or(INVALID)
}

fn visit(node: &RawValue, depth: usize, count: &mut usize) -> Result<(), &'static str> {
    *count += 1;
    if depth > 32 || *count > MAX_ITEMS {
        return Err(COMPLEX);
    }
    let raw = node.get();
    match raw.as_bytes().first() {
        Some(b'{') => {
            let Object(children) = serde_json::from_str::<Object<'_>>(raw).map_err(validation_error)?;
            for (_, value) in children {
                visit(value, depth + 1, count)?;
            }
        }
        Some(b'[') => {
            serde_json::Deserializer::from_str(raw)
                .deserialize_seq(Array { depth, count })
                .map_err(validation_error)?;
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
        // CPython's JSON decoder calls int() for integer tokens. The minus
        // sign does not count towards its default decimal digit limit.
        Some(b'-' | b'0'..=b'9') if raw.trim_start_matches('-').len() > 4300 => {
            return Err(INTEGER_LIMIT);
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
        for sign in ["", "-"] {
            let large = format!("{sign}{}", "8".repeat(4300));
            assert_eq!(validate(&format!("[{large}]")), Ok(()));
            assert_eq!(validate(&format!("[{large}8]")), Err(INTEGER_LIMIT));
        }
        assert_eq!(validate(&format!("[{}0]", "0,".repeat(19_998))), Ok(()));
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
