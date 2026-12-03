//! Rewrite only historical document constraints in a BPMN workflow extension.

use std::collections::HashMap;
use std::fmt;

use serde::Deserialize;
use serde::de::{MapAccess, Visitor};
use serde_json::{Value, value::RawValue};
use xml::reader::{ParserConfig, XmlEvent};

const OLD: &str = "document_type";
const NEW: &str = "document_format";
const NAMESPACE: &str = "https://galaris.ai/bpmn/v1";
const INVALID_JSON: &str = "Invalid persisted Process workflow JSON";
const INVALID_XML: &str = "Invalid persisted Process BPMN";

// JSONB has no semantic member order, but the workflow extension is a text
// document. Preserve the legacy serializer's object order and separators there
// without changing serde_json's object ordering for all the other crates.
enum Json {
    Object(Vec<(String, Json)>),
    Array(Vec<Json>),
    Scalar(Value),
}

struct Members<'a>(Vec<(String, &'a RawValue)>);

impl<'de> Deserialize<'de> for Members<'de> {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Object;
        impl<'de> Visitor<'de> for Object {
            type Value = Members<'de>;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a workflow JSON object")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut values: Vec<(String, &RawValue)> = Vec::new();
                let mut positions = HashMap::<String, usize>::new();
                while let Some((key, raw)) = map.next_entry::<String, &RawValue>()? {
                    if let Some(position) = positions.get(&key) {
                        values[*position].1 = raw;
                    } else {
                        positions.insert(key.clone(), values.len());
                        values.push((key, raw));
                    }
                }
                Ok(Members(values))
            }
        }
        deserializer.deserialize_map(Object)
    }
}

impl Json {
    fn parse(source: &str, depth: usize) -> Result<Self, &'static str> {
        // The compatibility codec is recursive too. Reject pathological input
        // before exhausting the action worker's stack.
        if depth > 1_000 {
            return Err(INVALID_JSON);
        }
        match source.trim_start().as_bytes().first() {
            Some(b'{') => {
                let Members(fields) = serde_json::from_str(source).map_err(|_| INVALID_JSON)?;
                fields
                    .into_iter()
                    .map(|(key, value)| Ok((key, Self::parse(value.get(), depth + 1)?)))
                    .collect::<Result<_, _>>()
                    .map(Self::Object)
            }
            Some(b'[') => serde_json::from_str::<Vec<&RawValue>>(source)
                .map_err(|_| INVALID_JSON)?
                .into_iter()
                .map(|value| Self::parse(value.get(), depth + 1))
                .collect::<Result<_, _>>()
                .map(Self::Array),
            _ => serde_json::from_str(source)
                .map(Self::Scalar)
                .map_err(|_| INVALID_JSON),
        }
    }

    fn member(&mut self, name: &str) -> Option<&mut Self> {
        match self {
            Self::Object(fields) => fields
                .iter_mut()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value),
            _ => None,
        }
    }

    fn equivalent(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Object(left), Self::Object(right)) => {
                left.len() == right.len()
                    && left.iter().all(|(key, value)| {
                        right.iter().any(|(other_key, other_value)| {
                            key == other_key && value.equivalent(other_value)
                        })
                    })
            }
            (Self::Array(left), Self::Array(right)) => {
                left.len() == right.len() && left.iter().zip(right).all(|(a, b)| a.equivalent(b))
            }
            (Self::Scalar(Value::Bool(flag)), Self::Scalar(Value::Number(number)))
            | (Self::Scalar(Value::Number(number)), Self::Scalar(Value::Bool(flag))) => {
                number.as_f64() == Some(if *flag { 1.0 } else { 0.0 })
            }
            (Self::Scalar(Value::Number(left)), Self::Scalar(Value::Number(right))) => {
                left == right || {
                    let is_float =
                        |number: &serde_json::Number| number.as_str().contains(['.', 'e', 'E']);
                    match (is_float(left), is_float(right)) {
                        (true, true) => left
                            .as_f64()
                            .zip(right.as_f64())
                            .is_some_and(|(a, b)| a == b),
                        (false, true) | (true, false) => {
                            let (integer, float) = if is_float(left) {
                                (right, left)
                            } else {
                                (left, right)
                            };
                            float.as_f64().is_some_and(|value| {
                                value.fract() == 0.0
                                    && (integer.as_str() == format!("{value:.0}")
                                        || (value == 0.0 && integer.as_str() == "-0"))
                            })
                        }
                        _ => false,
                    }
                }
            }
            (Self::Scalar(left), Self::Scalar(right)) => left == right,
            _ => false,
        }
    }

    fn render(&self, output: &mut String) -> Result<(), &'static str> {
        match self {
            Self::Object(fields) => {
                output.push('{');
                for (index, (key, value)) in fields.iter().enumerate() {
                    if index != 0 {
                        output.push_str(", ");
                    }
                    output.push_str(&serde_json::to_string(key).map_err(|_| INVALID_JSON)?);
                    output.push_str(": ");
                    value.render(output)?;
                }
                output.push('}');
            }
            Self::Array(values) => {
                output.push('[');
                for (index, value) in values.iter().enumerate() {
                    if index != 0 {
                        output.push_str(", ");
                    }
                    value.render(output)?;
                }
                output.push(']');
            }
            Self::Scalar(value) => {
                output.push_str(&serde_json::to_string(value).map_err(|_| INVALID_JSON)?)
            }
        }
        Ok(())
    }
}

fn rename_graph(graph: &mut Json) -> Result<bool, &'static str> {
    let mut changed = false;
    if let Some(Json::Array(variables)) = graph.member("variables") {
        for variable in variables {
            if let Json::Object(fields) = variable
                && let Some(index) = fields.iter().position(|(key, _)| key == OLD)
            {
                let old = fields.remove(index).1;
                if let Some((_, new)) = fields.iter_mut().find(|(key, _)| key == NEW) {
                    if !new.equivalent(&old) {
                        return Err("Conflicting persisted document format constraints");
                    }
                    *new = old;
                } else {
                    fields.push((NEW.into(), old));
                }
                changed = true;
            }
        }
    }
    if let Some(Json::Array(nodes)) = graph.member("nodes") {
        for node in nodes {
            if let Some(body) = node.member("body") {
                changed |= rename_graph(body)?;
            }
        }
    }
    Ok(changed)
}

struct Tag {
    start: usize,
    end: usize,
    closing: bool,
    empty: bool,
}

// The parser owns names, namespaces, well-formedness and entity decoding.
// A synchronized lexical cursor only supplies byte boundaries for splicing;
// reserializing the whole XML would change comments, layout and prefixes.
fn next_tag(source: &str, position: &mut usize) -> Result<Tag, &'static str> {
    loop {
        let start = *position + source[*position..].find('<').ok_or(INVALID_XML)?;
        let rest = &source[start..];
        let skip = if rest.starts_with("<!--") {
            Some((4, "-->"))
        } else if rest.starts_with("<![CDATA[") {
            Some((9, "]]>"))
        } else if rest.starts_with("<?") {
            Some((2, "?>"))
        } else {
            None
        };
        if let Some((offset, end)) = skip {
            *position = start + offset + rest[offset..].find(end).ok_or(INVALID_XML)? + end.len();
            continue;
        }
        if rest.starts_with("<!") {
            return Err(INVALID_XML);
        }
        let mut quote = None;
        for (index, byte) in rest.bytes().enumerate().skip(1) {
            if quote.is_some() {
                if quote == Some(byte) {
                    quote = None;
                }
            } else if matches!(byte, b'\'' | b'"') {
                quote = Some(byte);
            } else if byte == b'>' {
                *position = start + index + 1;
                return Ok(Tag {
                    start,
                    end: *position,
                    closing: rest.starts_with("</"),
                    empty: rest.as_bytes()[index - 1] == b'/',
                });
            }
        }
        return Err(INVALID_XML);
    }
}

pub fn rename_bpmn(source: &str) -> Result<Option<String>, &'static str> {
    if !source.contains(OLD) {
        return Ok(None);
    }
    let mut replacements = Vec::new();
    let mut cursor = 0;
    let mut open = Vec::new();
    let mut active: Option<(usize, String)> = None;
    let reader = ParserConfig::new()
        .override_encoding(Some(xml::Encoding::Utf8))
        .allow_multiple_root_elements(false);
    for event in reader.create_reader(source.as_bytes()) {
        match event.map_err(|_| INVALID_XML)? {
            XmlEvent::StartElement { name, .. } => {
                let tag = next_tag(source, &mut cursor)?;
                if tag.closing {
                    return Err(INVALID_XML);
                }
                open.push(tag.empty.then_some(tag.end));
                if name.local_name == "workflow" && name.namespace.as_deref() == Some(NAMESPACE) {
                    active = Some((tag.end, String::new()));
                }
            }
            XmlEvent::Characters(text) | XmlEvent::Whitespace(text) | XmlEvent::CData(text) => {
                if let Some((_, content)) = &mut active {
                    content.push_str(&text);
                }
            }
            XmlEvent::EndElement { name } => {
                let end = match open.pop().ok_or(INVALID_XML)? {
                    Some(end) => end,
                    None => {
                        let tag = next_tag(source, &mut cursor)?;
                        if !tag.closing {
                            return Err(INVALID_XML);
                        }
                        tag.start
                    }
                };
                if name.local_name == "workflow"
                    && name.namespace.as_deref() == Some(NAMESPACE)
                    && let Some((start, content)) = active.take()
                    && content.contains(OLD)
                {
                    let mut graph = Json::parse(&content, 0)?;
                    if rename_graph(&mut graph)? {
                        let mut replacement = String::new();
                        graph.render(&mut replacement)?;
                        let replacement = replacement
                            .replace('&', "&amp;")
                            .replace('>', "&gt;")
                            .replace('<', "&lt;");
                        replacements.push((start, end, replacement));
                    }
                }
            }
            XmlEvent::Doctype { .. } => return Err("DOCTYPE is forbidden in persisted BPMN"),
            _ => {}
        }
    }
    if replacements.is_empty() {
        return Ok(None);
    }
    let mut output = source.to_owned();
    for (begin, end, replacement) in replacements.into_iter().rev() {
        output.replace_range(begin..end, &replacement);
    }
    Ok(Some(output))
}

pub fn rename_snapshot(source: &str) -> Result<Option<String>, &'static str> {
    let mut snapshot = Json::parse(source, 0)?;
    if !matches!(snapshot, Json::Object(_)) {
        return Err(INVALID_JSON);
    }
    let Some(definition) = snapshot.member("definition") else {
        return Ok(None);
    };
    let mut changed = false;
    if let Some(graph) = definition.member("graph") {
        changed |= rename_graph(graph)?;
    }
    if let Some(Json::Scalar(Value::String(xml))) = definition.member("xml")
        && let Some(renamed) = rename_bpmn(xml)?
    {
        *xml = renamed;
        changed = true;
    }
    if !changed {
        return Ok(None);
    }
    let mut output = String::new();
    snapshot.render(&mut output)?;
    Ok(Some(output))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changes_only_namespaced_workflow_settings_and_preserves_surrounding_markup() {
        let head = "<?xml version='1.0'?><m xmlns:g='https://galaris.ai/bpmn/v1' xmlns:x='urn:fixture'>\r\n<!-- <g:workflow> document_type -->\n<x:workflow>{\"document_type\": \"unrelated\"}</x:workflow><g:workflow/><g:workflow x='1 > 0'>";
        let old = r#"<![CDATA[{"variables":[{"document_type":"table & <é>","name":"source"},{"default":{"document_type":"user-data"}}],"nodes":[{"body":{"variables":[{"document_type":"data","document_format":"data"}]}}]}]]>"#;
        let tail = "</g:workflow><?fixture same?><g:workflow>{&quot;document_type&quot;: 42}</g:workflow></m>";
        let renamed = rename_bpmn(&format!("{head}{old}{tail}")).unwrap().unwrap();
        assert_eq!(
            renamed,
            format!(
                "{head}{}{tail}",
                r#"{"variables": [{"name": "source", "document_format": "table &amp; &lt;é&gt;"}, {"default": {"document_type": "user-data"}}], "nodes": [{"body": {"variables": [{"document_format": "data"}]}}]}"#
            )
        );
        assert_eq!(rename_bpmn(&renamed), Ok(None));
    }

    #[test]
    fn refuses_conflicting_constraints_or_doctype_without_reading_user_payloads_as_constraints() {
        let conflict = r#"{"definition":{"graph":{"variables":[{"document_type":"text","document_format":"data"}]}},"input":{"document_type":"untouched"}}"#;
        assert_eq!(
            rename_snapshot(conflict),
            Err("Conflicting persisted document format constraints")
        );
        assert_eq!(
            rename_bpmn("<!DOCTYPE x [<!ENTITY demo 'document_type'>]><x>&demo;</x>"),
            Err("DOCTYPE is forbidden in persisted BPMN")
        );
        let unrelated = r#"{"definition":{"graph":{"variables":[{"default":{"document_type":"untouched"}}]}},"input":{"document_type":"untouched"}}"#;
        assert_eq!(rename_snapshot(unrelated), Ok(None));
    }
}
