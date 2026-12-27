//! Static Document App validation. Storing a declaration does not grant access
//! to its Dataset. The runtime binds separate reader consent to a revision.

use std::collections::BTreeSet;

use serde::{Deserialize, Deserializer, de::{Visitor, MapAccess}};
use uuid::Uuid;

use crate::core::editorial::fragment::{Element, Fragment};

const MAX_APPS: usize = 10;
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
    #[serde(default)]
    html: String,
    #[serde(default)]
    css: String,
    #[serde(default)]
    javascript: String,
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
                } else if entries.len() == 10 {
                    return Err(serde::de::Error::custom("Too many Dataset bindings."));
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
    fragment: &Fragment, html: &str, protected: bool,
) -> Result<(), &'static str> {
    declarations(fragment, html, protected).map(drop)
}

pub(in crate::app::document) fn declarations(
    fragment: &Fragment, html: &str, protected: bool,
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
        if html.chars().count() > 2_000_000 {
            return Err("The Document application exceeds its HTML limit.");
        }
        validate_bindings(&apps.bindings)?;
        let bindings = std::mem::take(&mut apps.bindings);
        apps.add(RAW_ID.to_owned(), "Document".to_owned(), bindings);
    }
    if apps.count > MAX_APPS {
        return Err("A document supports at most 10 application blocks.");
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
            if !identifier(&app.id)
                || app.title.is_empty()
                || app.title.chars().count() > 120
                || app.html.chars().count() > 2_000_000
                || app.css.chars().count() > 50_000
                || app.javascript.chars().count() > 100_000
            {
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
            } else if self.bindings.len() == 10 {
                return Err("A document application supports at most 10 Dataset bindings.");
            } else {
                self.bindings.push((alias.to_owned(), binding));
            }
            self.raw = true;
        }
        Ok(())
    }
}

fn validate_bindings(bindings: &[(String, Binding)]) -> Result<(), &'static str> {
    if bindings.len() > 10 {
        return Err("A document application supports at most 10 Dataset bindings.");
    }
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
    value.len() <= 40
        && bytes.next().is_some_and(|first| first.is_ascii_lowercase())
        && bytes.all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'-' | b'_')
        })
}
