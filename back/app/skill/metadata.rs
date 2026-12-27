use serde::Deserialize;

use super::storage::{Error, valid_code};

#[derive(Deserialize)]
struct Frontmatter {
    name: Option<String>,
    description: Option<String>,
}

fn yaml<T: serde::de::DeserializeOwned>(input: &str) -> Result<T, Error> {
    let options = serde_saphyr::options! {
        budget: serde_saphyr::budget! {
            max_documents: 1,
            max_reader_input_bytes: None,
            max_events: usize::MAX,
            max_nodes: usize::MAX,
            max_total_scalar_bytes: usize::MAX,
        },
    };
    serde_saphyr::from_str_with_options(input, options)
        .map_err(|_| Error::Invalid("Frontmatter YAML invalide"))
}

pub(super) fn from_markdown(
    content: &str,
    expected: Option<&str>,
) -> Result<(String, String), Error> {
    let mut lines = content.trim_start_matches('\u{feff}').lines();
    if !matches!(lines.next(), Some(line) if line.trim() == "---") {
        return Err(Error::Invalid(
            "SKILL.md doit commencer par un frontmatter YAML délimité par ---",
        ));
    }
    let mut source = String::new();
    loop {
        let line = lines.next().ok_or(Error::Invalid(
            "Le frontmatter YAML de SKILL.md n’est pas fermé",
        ))?;
        if line.trim() == "---" {
            break;
        }

        source.push_str(line);
        source.push('\n');
    }
    let data: Frontmatter = yaml(&source)?;
    let name = data
        .name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .ok_or(Error::Invalid(
            "Le frontmatter de SKILL.md doit contenir name",
        ))?;
    let description = data
        .description
        .as_deref()
        .map(str::trim)
        .filter(|description| !description.is_empty())
        .ok_or(Error::Invalid(
            "Le frontmatter de SKILL.md doit contenir description",
        ))?;
    let mut code = String::new();
    let mut separator = false;
    for character in name.chars().flat_map(char::to_lowercase) {
        if character.is_ascii_lowercase() || character.is_ascii_digit() {
            if separator && !code.is_empty() {
                code.push('-');
            }
            code.push(character);
            separator = false;
        } else {
            separator = true;
        }
    }
    if !valid_code(&code) || expected.is_some_and(|expected| expected != code) {
        return Err(Error::Invalid(
            "Le name du frontmatter ne correspond pas au code de la compétence",
        ));
    }
    Ok((code, description.to_owned()))
}

/// JSON flow syntax is also YAML. Render the validated mapping untouched except
/// for name, and preserve the original document body on ownership conversion.
pub(super) fn rename_markdown(content: &str, code: &str) -> Result<String, Error> {
    let content = content.trim_start_matches('\u{feff}');
    let mut lines = content.split_inclusive('\n');
    let first = lines.next().ok_or(Error::Invalid("Frontmatter absent"))?;
    if first.trim() != "---" {
        return Err(Error::Invalid("Frontmatter absent"));
    }
    let mut offset = first.len();
    loop {
        let line = lines.next().ok_or(Error::Invalid(
            "Le frontmatter YAML de SKILL.md n’est pas fermé",
        ))?;
        if line.trim() == "---" {
            let source = &content[first.len()..offset];

            let mut value: serde_json::Value = yaml(source)?;
            value
                .as_object_mut()
                .ok_or(Error::Invalid("Frontmatter YAML invalide"))?
                .insert("name".to_owned(), serde_json::Value::from(code));
            let data = serde_json::to_string(&value)
                .map_err(|_| Error::Invalid("Frontmatter YAML invalide"))?;
            let result = format!("---\n{data}\n---\n{}", &content[offset + line.len()..]);
            from_markdown(&result, Some(code))?;
            return Ok(result);
        }
        offset += line.len();
    }
}

#[derive(Deserialize, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(super) enum Loading {
    Eager,
    #[default]
    Deferred,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Runtime {
    loading: Loading,
}

pub(super) fn loading(policy: &str) -> Loading {
    yaml::<Runtime>(policy)
        .map(|config| config.loading)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_flat_metadata_and_runtime_preserve_the_policy_and_body() {
        let fields = (0..5_000)
            .map(|id| format!("  property-{id}: entry\n"))
            .collect::<String>();
        let text = format!(
            "---\nname: old-name\ndescription: only a fixture\nmetadata:\n{fields}---\nbody"
        );
        let renamed = rename_markdown(&text, "new-name").unwrap();
        assert!(renamed.contains("property-4999"));
        assert!(renamed.ends_with("\nbody"));
        assert_eq!(
            loading(&format!("#{}\nloading: eager", "x".repeat(4096))),
            Loading::Eager
        );
    }

    #[test]
    fn structured_yaml_remains_data_and_multiline_description_is_preserved() {
        let valid = "\u{feff}---\r\nname: 'Planning Notes'\r\ndescription: >-\r\n  Organize a set of notes.\r\n  Keep each heading.\r\nmetadata: {version: 1}\r\n---\r\n# Notes";
        assert_eq!(
            from_markdown(valid, Some("planning-notes")).unwrap(),
            (
                "planning-notes".into(),
                "Organize a set of notes. Keep each heading.".into()
            )
        );
        assert!(from_markdown(valid, Some("other")).is_err());
        assert!(from_markdown("---\nname: a\ndescription: ['not a scalar']\n---", None).is_err());
        assert!(from_markdown("---\nname: a\ndescription: ok", None).is_err());
    }

    #[test]
    fn runtime_metadata_never_changes_rights_and_has_one_supported_option() {
        assert_eq!(loading("loading: eager"), Loading::Eager);
        for invalid in [
            "",
            "loading: immediate",
            "loading: eager\nallowed: true",
            "[]",
        ] {
            assert_eq!(loading(invalid), Loading::Deferred);
        }
    }
}
