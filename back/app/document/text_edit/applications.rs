//! Static Document App validation. Storing a declaration does not grant access
//! to its Dataset. The runtime binds separate reader consent to a revision.

use std::collections::BTreeSet;

use serde::{Deserialize, Deserializer, de::{Visitor, MapAccess}};
use uuid::Uuid;

use crate::core::editorial::fragment::{Element, Fragment};

const RAW_ID: &str = "document-html";

#[derive(Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
enum Access {
    #[default]
    Read,
    Write,
}

#[derive(Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Binding {
    uri: String,
    #[serde(default)]
    access: Access,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Application {
    id: String,
    title: String,
    #[serde(default, rename = "html")]
    _html: String,
    #[serde(default, rename = "css")]
    _css: String,
    #[serde(default, rename = "javascript")]
    _javascript: String,
    #[serde(default, deserialize_with="bindings_in_order")]
    datasets: Vec<(String, Binding)>,
}

// The permission dialog follows the author's declaration order.
fn bindings_in_order<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<(String, Binding)>, D::Error> {
    struct Bindings;
    impl<'de> Visitor<'de> for Bindings {
        type Value = Vec<(String, Binding)>;

        fn expecting(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            out.write_str("a map of Dataset bindings")
        }

        fn visit_map<M: MapAccess<'de>>(self, mut values: M) -> Result<Self::Value, M::Error> {
            let mut entries: Self::Value = Vec::new();
            while let Some((alias, binding)) = values.next_entry::<String, Binding>()? {
                if let Some((_,previous)) = entries.iter_mut().find(|(key,_)| *key == alias) {
                    *previous = binding;
                } else {
                    entries.push((alias,binding));
                }
            }
            Ok(entries)
        }
    }
    d.deserialize_map(Bindings)
}

#[derive(Default)]
struct Apps {
    ids: BTreeSet<String>,
    declarations: Vec<Declaration>,
    count: usize,
    duplicate_id: bool,
    raw: bool,
    bindings: Vec<(String, Binding)>,
}

pub(in crate::app::document) struct Declaration {
    pub(in crate::app::document) key: String,
    pub(in crate::app::document) title: String,
    pub(in crate::app::document) alias: String,
    pub(in crate::app::document) uri: String,
    pub(in crate::app::document) access: &'static str,
}

pub(super) fn validate(
    fragment: &Fragment, protected: bool,
) -> Result<(), &'static str> {
    declarations(fragment, protected).map(drop)
}

pub(in crate::app::document) fn declarations(
    fragment: &Fragment,
    protected: bool,
) -> Result<Vec<Declaration>, &'static str> {
    let mut apps = Apps::default();
    for element in fragment.elements() {
        let mut pending = vec![(element, 0usize, None)];
        while let Some((element, depth, parent)) = pending.pop() {
            let tag = element.tag();
            pending.extend(
                element
                    .elements()
                    .rev()
                    .map(|child| (child, depth + 1, Some(tag))),
            );
            apps.scan(element, depth, parent)?;
        }
    }
    if apps.raw {
        validate_bindings(&apps.bindings)?;
        let bindings = std::mem::take(&mut apps.bindings);
        apps.add(RAW_ID.to_owned(), "Document".to_owned(), bindings);
    }
    if apps.duplicate_id {
        return Err("Application identifiers must be unique within a document.");
    }
    if protected && apps.count != 0 {
        return Err("Managed editorial documents cannot contain applications.");
    }
    Ok(apps.declarations)
}

impl Apps {
    fn add(&mut self, id: String, title: String, bindings: Vec<(String, Binding)>) {
        self.declarations.extend(bindings.into_iter().map(|(alias,binding)| Declaration {
            key: id.clone(), title: title.clone(), alias, uri: binding.uri,
            access: if binding.access == Access::Write { "write" } else { "read" },
        }));
        self.duplicate_id |= !self.ids.insert(id);
        self.count += 1;
    }

    fn scan(
        &mut self,
        element: Element<'_>,
        depth: usize,
        parent: Option<&str>,
    ) -> Result<(), &'static str> {
        let tag = element.tag();
        let attrs = element.attributes();
        if tag == "code"
            && attrs.get("class").is_some_and(|class| {
                class
                    .split_whitespace()
                    .any(|name| name == "language-galaris-app")
            })
        {
            if depth != 1 || parent != Some("pre") {
                return Err("Application blocks must be top-level pre/code blocks.");
            }
            let source = element
                .text_only()
                .ok_or("Application JSON must be escaped text inside its code block.")?;
            let app: Application =
                serde_json::from_str(&source).map_err(|_| "Invalid document application JSON.")?;
            if !identifier(&app.id) || app.title.is_empty() {
                return Err("Invalid document application fields.");
            }
            validate_bindings(&app.datasets)?;
            self.add(app.id, app.title, app.datasets);
        }
        self.raw |= matches!(
            tag,
            "script" | "style" | "form" | "canvas" | "svg" | "input" | "button" | "div" | "section"
        ) || attrs.keys().any(|name| name.starts_with("on"));
        if let Some(uri) = attrs.get("data-dataset").filter(|uri| !uri.is_empty()) {
            let alias = attrs
                .get("data-dataset-alias")
                .filter(|alias| !alias.is_empty())
                .map_or("entries", String::as_str);
            let access = match attrs
                .get("data-dataset-access")
                .filter(|access| !access.is_empty())
                .map(String::as_str)
            {
                Some("read") => Access::Read,
                Some("write") => Access::Write,
                None if tag == "form" => Access::Write,
                None => Access::Read,
                _ => return Err("Invalid Dataset access declaration."),
            };
            let binding = Binding {
                uri: uri.clone(),
                access,
            };
            validate_binding(&binding)?;
            if let Some((_,other)) = self.bindings.iter().find(|(key,_)| key == alias) {
                if other != &binding {
                    return Err("Conflicting Dataset declarations.");
                }
            } else {
                self.bindings.push((alias.to_owned(), binding));
            }
            self.raw = true;
        }
        Ok(())
    }
}

fn validate_bindings(bindings: &[(String, Binding)]) -> Result<(), &'static str> {
    for (alias, binding) in bindings {
        if !identifier(alias) {
            return Err("Dataset aliases must be short lowercase identifiers.");
        }
        validate_binding(binding)?;
    }
    Ok(())
}

fn validate_binding(binding: &Binding) -> Result<(), &'static str> {
    let id = binding
        .uri
        .strip_prefix("data://")
        .or_else(|| binding.uri.strip_prefix("document://"));
    let valid = id.is_some_and(|value| {
        Uuid::parse_str(value)
            .is_ok_and(|id| id.hyphenated().encode_lower(&mut Uuid::encode_buffer()) == value)
    });
    valid
        .then_some(())
        .ok_or("Invalid Dataset URI declaration.")
}

fn identifier(value: &str) -> bool {
    let mut bytes = value.bytes();
    bytes.next().is_some_and(|first| first.is_ascii_lowercase())
        && bytes.all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'-' | b'_')
        })
}

#[test]
fn long_document_app_preserves_independent_dataset_declarations() {
    use crate::core::editorial::fragment::{Profile, parse_fragment};
    let mut html = format!("<section>{}</section>", "a".repeat(2_000_001));
    for n in 0..11 {
        html.push_str(&format!(
            "<div data-dataset=\"data://{}\" data-dataset-alias=\"series{n}\"></div>",
            Uuid::new_v4()
        ));
    }
    let fragment = parse_fragment(&html, Profile::Document).unwrap();
    let items = declarations(&fragment, false).unwrap();
    assert_eq!(items.len(), 11);
    assert_eq!(items.last().unwrap().alias, "series10");
    assert!(declarations(&fragment, true).is_err());
}
