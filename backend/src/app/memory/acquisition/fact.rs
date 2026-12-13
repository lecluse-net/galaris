use super::*;
use crate::core::editorial::{
    fragment::{Profile, escape_text, parse_fragment},
    safe_text,
};
use caseless::Caseless;
use serde::{Deserialize, Serialize};
use unicode_normalization::{UnicodeNormalization, char::canonical_combining_class};

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Fact {
    #[serde(default)]
    subject_ref: String,
    pub predicate: String,
    value: Value,
    #[serde(default)]
    negated: bool,
    unit: Option<String>,
}

pub(super) struct Draft {
    pub fact: Fact,
    pub html: String,
    pub visible: String,
    pub keywords: Vec<String>,
    pub temporal: Option<String>,
    pub contacts: Vec<(&'static str, Uuid)>,
    pub documents: Vec<(&'static str, Uuid)>,
}

fn reference(uri: &str, agent: i32) -> Result<(String, Option<Uuid>), InferenceError> {
    if uri == format!("galaris://agent/{agent}") {
        return Ok((uri.to_owned(), None));
    }
    let (scheme, id) = uri.split_once("://").ok_or(INVALID)?;
    if !matches!(scheme, "document" | "memory") {
        return Err(INVALID);
    }
    let id = Uuid::parse_str(id).map_err(|_| INVALID)?;
    Ok((format!("{scheme}://{id}"), Some(id)))
}

impl Draft {
    pub fn parse(args: &Value, agent: i32) -> Result<Self, InferenceError> {
        let mut fact: Fact = if args["fact"].is_null() {
            serde_json::from_str(args["content"].as_str().ok_or(INVALID)?)
        } else {
            Fact::deserialize(&args["fact"])
        }
        .map_err(|_| INVALID)?;
        let mut contacts = Vec::new();
        let mut documents = Vec::new();
        if fact.subject_ref.is_empty() {
            fact.subject_ref = format!("galaris://agent/{agent}");
        }
        let (subject, contact) = reference(&fact.subject_ref, agent)?;
        fact.subject_ref = subject;
        let label = if let Some(contact) = contact {
            if fact.subject_ref.starts_with("document://") {
                documents.push(("fact_subject", contact));
                "Document".to_string()
            } else {
                contacts.push(("fact_subject", contact));
                "Contact".to_string()
            }
        } else {
            format!("Agent {agent}")
        };
        let plain: String = fact
            .predicate
            .chars()
            .default_case_fold()
            .nfkd()
            .filter(|&ch| canonical_combining_class(ch) == 0)
            .collect();
        fact.predicate = plain
            .trim()
            .split(|c: char| c.is_whitespace() || c == '-')
            .filter(|v| !v.is_empty())
            .collect::<Vec<_>>()
            .join("_");
        if !fact.predicate.starts_with(|c: char| c.is_ascii_lowercase())
            || fact.predicate.len() > 80
            || !fact
                .predicate
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
        {
            return Err(INVALID);
        }
        let value = match &mut fact.value {
            Value::String(v) => {
                *v = v.trim().to_owned();
                if v.is_empty() || v.chars().count() > 500 || v.contains(['\n', '\r', '<', '>']) {
                    return Err(INVALID);
                }
                escape_text(v)
            }
            Value::Bool(v) => v.to_string(),
            Value::Number(v) if v.as_f64().is_some_and(f64::is_finite) => v.to_string(),
            Value::Object(v) if v.len() == 1 => {
                let (uri, contact) =
                    reference(v.get("ref").and_then(Value::as_str).ok_or(INVALID)?, agent)?;
                if let Some(id) = contact {
                    if uri.starts_with("document://") {
                        documents.push(("fact_value", id));
                    } else {
                        contacts.push(("fact_value", id));
                    }
                }
                v.insert("ref".into(), json!(uri));
                format!("<a href=\"{uri}\">{uri}</a>")
            }
            _ => return Err(INVALID),
        };
        let mut html = format!(
            "<table><tbody><tr><th>subject</th><td><a href=\"{}\">{label}</a></td></tr><tr><th>predicate</th><td>{}</td></tr><tr><th>value</th><td>{}</td></tr>",
            fact.subject_ref, fact.predicate, value
        );
        if fact.negated {
            html.push_str("<tr><th>negated</th><td>true</td></tr>");
        }
        if let Some(unit) = fact.unit.as_deref().filter(|v| !v.is_empty()) {
            if unit.chars().count() > 32 {
                return Err(INVALID);
            }
            html.push_str(&format!(
                "<tr><th>unit</th><td>{}</td></tr>",
                escape_text(unit)
            ));
        }
        html.push_str("</tbody></table>");
        let visible = parse_fragment(&html, Profile::RichText, true)
            .and_then(|v| v.visible_text())
            .map_err(|_| INVALID)?;
        let mut keywords: Vec<String> = match &args["keywords"] {
            Value::Null => vec![],
            Value::String(v) => serde_json::from_str(v).unwrap_or_else(|_| vec![v.clone()]),
            v => Vec::deserialize(v).map_err(|_| INVALID)?,
        };
        for word in &mut keywords {
            *word = word.trim().to_owned();
        }
        keywords.retain(|v| !v.is_empty());
        if keywords.len() > 50 || keywords.iter().any(|v| v.chars().count() > 100) {
            return Err(INVALID);
        }
        let temporal = (!args["temporal"].is_null())
            .then(|| {
                super::super::browse::calendar_match::canonical_anchor(&args["temporal"])
                    .ok_or(INVALID)
            })
            .transpose()?;
        let draft = Self {
            fact,
            html,
            visible,
            keywords,
            temporal,
            contacts,
            documents,
        };
        if draft
            .fields()
            .iter()
            .any(|v| v.contains('\0') || !safe_text(v))
        {
            return Err(INVALID);
        }
        Ok(draft)
    }

    pub fn fields(&self) -> Vec<&str> {
        let mut fields = vec![
            self.html.as_str(),
            self.visible.as_str(),
            self.fact.predicate.as_str(),
        ];
        fields.extend(self.fact.value.as_str());
        fields.extend(self.fact.unit.as_deref());
        fields.extend(self.keywords.iter().map(String::as_str));
        fields
    }
}
