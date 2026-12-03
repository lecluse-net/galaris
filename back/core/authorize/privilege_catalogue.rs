//! Privilege declarations embedded in the binary, independent of Python or the ORM.

use std::collections::BTreeMap;

const DECLARATIONS: &str = include_str!("privileges.catalog");

pub(crate) fn labels() -> Result<BTreeMap<&'static str, String>, String> {
    parse(DECLARATIONS)
}

fn parse(declarations: &str) -> Result<BTreeMap<&str, String>, String> {
    let mut labels = BTreeMap::new();
    for (index, line) in declarations.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let parts: Vec<_> = line.split_ascii_whitespace().collect();
        let [owner, code] = parts.as_slice() else {
            return Err(format!("invalid bundled privilege declaration on line {}", index + 1));
        };
        let valid_owner = owner.split_once('.').is_some_and(|(layer, module)| {
            matches!(layer, "app" | "core" | "bridge") && module.split('.').all(|segment| {
                !segment.is_empty() && segment.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
            })
        });
        if !valid_owner || code.len() > 100 || !code.as_bytes()[0].is_ascii_uppercase()
            || !code.bytes().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == b'_')
        {
            return Err(format!("invalid bundled privilege declaration on line {}", index + 1));
        }
        if labels.insert(*code, format!("privilege.{code}")).is_some() {
            return Err(format!("duplicate bundled privilege code {code:?} on line {}", index + 1));
        }
    }
    if labels.is_empty() {
        return Err("bundled privilege catalogue is empty".into());
    }
    Ok(labels)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bad_or_empty_manifest_cannot_trigger_authoritative_deletion() {
        for invalid in [
            "", "# only a comment", "app.example", "other.example SOME_ACCESS",
            "app.example. SOME_ACCESS", "app.example some_access",
            "app.example SOME_ACCESS\ncore.example SOME_ACCESS",
        ] {
            assert!(parse(invalid).is_err(), "{invalid:?}");
        }
        assert_eq!(parse("app.example SOME_ACCESS\n").unwrap()["SOME_ACCESS"], "privilege.SOME_ACCESS");
        assert!(labels().is_ok());
    }
}
