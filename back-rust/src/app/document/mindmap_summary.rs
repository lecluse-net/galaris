//! Read the text projection of the built-in version-1 Mindmap format.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Deserializer};

use super::summary_source::{editorial_space, editorial_text};

const INVALID: &str = "The Document summary source is not a valid Mindmap";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Map {
    version: u8,
    nodes: Vec<Node>,
    #[serde(default)]
    connectors: Vec<Connector>,
    theme: Option<Theme>,
    background_color: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Node {
    id: String,
    #[serde(deserialize_with = "required_parent")]
    parent: Option<String>,
    title: String,
    #[serde(default)]
    note: String,
    #[serde(default)]
    link: String,
    #[serde(default)]
    body_html: String,
    #[serde(default)]
    icon: String,
    #[serde(rename = "checked")]
    _checked: Option<bool>,
    value: Option<String>,
}

fn required_parent<'de, D: Deserializer<'de>>(input: D) -> Result<Option<String>, D::Error> {
    Option::deserialize(input)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Connector {
    source: String,
    target: String,
    label: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Theme {
    id: String,
    version: u64,
}

fn key(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 80
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

fn palette(value: &str) -> bool {
    value.len() <= 64
        && value.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
        && value
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

fn valid_node(node: &Node) -> bool {
    // Links, icons and check marks are never interpreted or included in a
    // summary. Validate the text and graph fields, without rendering icons.
    key(&node.id)
        && node.parent.as_deref().is_none_or(key)
        && node.title.chars().count() <= 500
        && node.note.chars().count() <= 16_000
        && node.link.chars().count() <= 2048
        && node.body_html.chars().count() <= 128_000
        && node.icon.chars().count() <= 1_000_000
        && node
            .value
            .as_ref()
            .is_none_or(|value| value.chars().count() <= 2048)
}

pub(super) mod export;

fn validate(map: &Map) -> Result<Vec<&Node>, &'static str> {
    if map.version != 1
        || !(1..=2000).contains(&map.nodes.len())
        || map.connectors.len() > 1000
        || map.theme.as_ref().is_some_and(|theme| {
            !palette(&theme.id) || !(1..=(1 << 53) - 1).contains(&theme.version)
        })
        || map.background_color.as_deref().is_some_and(|color| {
            !palette(color)
                && !color.strip_prefix('#').is_some_and(|hex| {
                    hex.len() == 6 && hex.bytes().all(|byte| byte.is_ascii_hexdigit())
                })
        })
    {
        return Err(INVALID);
    }
    let mut ids = BTreeSet::new();
    let mut children = BTreeMap::<Option<&str>, Vec<&Node>>::new();
    for node in &map.nodes {
        if !valid_node(node) || !ids.insert(node.id.as_str()) {
            return Err(INVALID);
        }
        children
            .entry(node.parent.as_deref())
            .or_default()
            .push(node);
    }
    let Some(&[root]) = children.get(&None).map(Vec::as_slice) else {
        return Err(INVALID);
    };
    let mut stack = vec![(root, 0)];
    let mut ordered = Vec::new();
    while let Some((node, depth)) = stack.pop() {
        if depth > 48 || ordered.len() >= ids.len() {
            return Err(INVALID);
        }
        ordered.push(node);
        if let Some(descendants) = children.get(&Some(node.id.as_str())) {
            stack.extend(descendants.iter().rev().map(|&child| (child, depth + 1)));
        }
    }
    if ordered.len() != ids.len() {
        return Err(INVALID);
    }

    let mut pairs = BTreeSet::new();
    for connector in &map.connectors {
        let pair = [connector.source.as_str(), connector.target.as_str()];
        let ordered = (pair[0].min(pair[1]), pair[0].max(pair[1]));
        if pair[0] == pair[1]
            || !pair.iter().all(|id| ids.contains(id))
            || !pairs.insert(ordered)
            || connector.label.chars().count() > 120
            || connector.label.trim_matches(editorial_space).is_empty()
        {
            return Err(INVALID);
        }
    }
    Ok(ordered)
}

pub(super) fn extract(source: &str) -> Result<String, &'static str> {
    let map: Map = serde_json::from_str(source).map_err(|_| INVALID)?;
    let ordered = validate(&map)?;
    let mut output = Vec::new();
    for node in ordered {
        for value in [
            node.title.as_str(),
            node.value.as_deref().unwrap_or(""),
            node.note.as_str(),
        ] {
            if !value.is_empty() {
                output.push(value.to_owned());
            }
        }
        if !node.body_html.is_empty() {
            let body =
                editorial_text(&node.body_html).map_err(|_| INVALID)?;
            if !body.is_empty() {
                output.push(body);
            }
        }
    }
    for connector in &map.connectors {
        output.push(connector.label.clone());
    }
    Ok(output.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn projection_keeps_branch_order_and_only_visible_rich_content() {
        let map = r#"{"version":1,"nodes":[
            {"id":"child","parent":"root","title":"Child","body_html":"<p>Evidence</p><script>hiddenFragment()</script>"},
            {"id":"root","parent":null,"title":"Root","link":"https://example.test/"},
            {"id":"sibling","parent":"root","title":"Sibling","value":"42"}
        ],"connectors":[{"source":"child","target":"sibling","label":"Measured"}]}"#;
        assert_eq!(extract(map), Ok("Root\nChild\nEvidence\nSibling\n42\nMeasured".into()));
        assert!(extract(&map.replace("\"parent\":null", "\"parent\":\"sibling\"")).is_err());
    }
}
