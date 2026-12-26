use super::*;
use crate::app::{
    file_share,
    process::{execution_plan::scalar_reply, run_inputs::media_matches},
};

const MISSING_SOURCE: &str =
    "Supply an accessible file from this conversation or an authorized search.";
const INVALID_VALUE: &str = "Supply a value matching the declared type.";
const UNCONFIRMED: &str =
    "Ask whether this value is unavailable. A missing value is not a confirmed absence.";

pub(super) fn resource(field: &Value) -> bool {
    matches!(field["type"].as_str(), Some("File" | "Document"))
}

pub(in crate::app::process) fn normalize(field: &Value, raw: &Value, typed: bool) -> Option<Value> {
    if !resource(field) {
        return scalar_reply(field, raw, typed);
    }
    let value = if typed {
        raw.clone()
    } else {
        json!({"type":field["type"], "value":raw})
    };
    if value["type"] != field["type"]
        || value["value"].is_null() && field["nullable"] != true
        || !bpmn_linear_compiler::call_profile::envelope(&value, 0, &mut 20_000, &mut 0)
    {
        return None;
    }
    Some(value)
}

/// A wrong value for one declared field must not discard the other answers.
/// Unknown names, in contrast, are a malformed tool request.
pub(super) fn checked(
    fields: &[Value],
    raw: Map<String, Value>,
    typed: bool,
    issues: &mut Map<String, Value>,
) -> Result<Map<String, Value>, InferenceError> {
    let mut result = Map::new();
    for (name, value) in raw {
        let field = fields
            .iter()
            .find(|field| field["name"] == name)
            .ok_or(INVALID)?;
        if let Some(value) = normalize(field, &value, typed) {
            result.insert(name, value);
        } else {
            issues.insert(name, json!(INVALID_VALUE));
        }
    }
    Ok(result)
}

pub(in crate::app::process) fn references(
    fields: &[Value],
    values: &Map<String, Value>,
) -> BTreeSet<String> {
    fields
        .iter()
        .filter(|v| resource(v))
        .filter_map(|field| {
            values.get(field["name"].as_str()?)?["value"]
                .as_str()
                .map(str::to_owned)
        })
        .collect()
}

pub(in crate::app::process) async fn sources(
    tx: &mut Tx<'_>,
    room: Uuid,
    agent: i32,
    user: i32,
    run: Option<Uuid>,
    fields: &[Value],
    values: &Map<String, Value>,
) -> Result<BTreeMap<String, Value>, InferenceError> {
    resolve(tx, room, agent, user, run, references(fields, values)).await
}

async fn resolve(
    tx: &mut Tx<'_>,
    room: Uuid,
    agent: i32,
    user: i32,
    run: Option<Uuid>,
    mut references: BTreeSet<String>,
) -> Result<BTreeMap<String, Value>, InferenceError> {
    let mut result = BTreeMap::new();
    if let Some(run) = run {
        result = crate::app::process::run_inputs::attachments(tx, run, &references)
            .await
            .map_err(storage)?;
        references.retain(|uri| !result.contains_key(uri));
    }
    result.extend(file_share::input_sources(tx, room, agent, user, references).await?);
    Ok(result)
}

pub(in crate::app::process) fn validate_sources(
    fields: &[Value],
    values: &mut Map<String, Value>,
    sources: &BTreeMap<String, Value>,
    previous: Option<&Value>,
    issues: &mut Map<String, Value>,
) {
    for field in fields.iter().filter(|field| resource(field)) {
        let Some(name) = field["name"].as_str() else {
            continue;
        };
        let Some(uri) = values.get(name).and_then(|v| v["value"].as_str()) else {
            continue;
        };
        let problem = match sources.get(uri) {
            None => MISSING_SOURCE,
            Some(info)
                if previous
                    .and_then(|m| m.get(uri))
                    .is_some_and(|old| old != info) =>
            {
                "The source has changed. Check it again before confirming."
            }
            Some(info)
                if field["type"] == "Document"
                    && (!info["document_format"].is_string()
                        || !field["document_format"].is_null()
                            && field["document_format"] != info["document_format"]) =>
            {
                "Provide a document in the requested format."
            }
            Some(info)
                if !info["media_type"]
                    .as_str()
                    .is_some_and(|media| media_matches(field, media)) =>
            {
                "Provide a file matching the requested media type."
            }
            _ => continue,
        };
        values.remove(name);
        issues.insert(name.to_owned(), json!(problem));
    }
}

fn confirmed_absence(decision: &Value, name: &str, message: &str) -> bool {
    decision["values"].get(name).is_some_and(Value::is_null)
        && decision["null_evidence"][name]
            .as_str()
            .map(str::trim)
            .is_some_and(|quote| !quote.is_empty() && message.contains(quote))
}

impl Inputs {
    pub(super) async fn collect(
        &mut self,
        tx: &mut Tx<'_>,
        decision: &Value,
        retrieved: &BTreeSet<String>,
    ) -> Result<bool, InferenceError> {
        let single = decision["single_launch"] == true;
        let mut assessed = checked(
            &self.fields,
            decision["values"].as_object().ok_or(INVALID)?.clone(),
            false,
            &mut self.issues,
        )?;
        let mut evidence: BTreeSet<_> = self.attachments.iter().cloned().collect();
        evidence.extend(retrieved.iter().cloned());
        evidence.extend(self.sources.keys().cloned());
        for field in &self.fields {
            let name = field["name"].as_str().ok_or(DENIED)?;
            let proposal = self.proposed.remove(name);
            let extracted = assessed.remove(name);
            // Normalization drops invalid values. A rejected correction must
            // not look like an omitted field and silently confirm the other
            // answer. Retain the previous value until the human clarifies.
            if self.proposed_names.contains(name)
                && decision["values"].get(name).is_some()
                && proposal != extracted
            {
                self.issues.insert(
                    name.to_owned(),
                    json!("Conflicting answers. Ask which value to use."),
                );
                continue;
            }
            let Some(value) = extracted.or(proposal) else {
                // An invalid correction blocks launch but must not erase a
                // valid prior answer. Only explicit, valid updates replace it.
                continue;
            };
            if value["value"].is_null()
                && self.known.get(name) != Some(&value)
                && !confirmed_absence(decision, name, &self.message)
            {
                self.issues.insert(name.to_owned(), json!(UNCONFIRMED));
                continue;
            }
            if resource(field)
                && let Some(uri) = value["value"].as_str()
                && !evidence.contains(uri)
                && !self.message.split_whitespace().any(|token| token == uri)
            {
                self.issues.insert(name.to_owned(), json!(MISSING_SOURCE));
                continue;
            }
            self.issues.remove(name);
            self.known.insert(name.to_owned(), value);
        }
        let wanted = references(&self.fields, &self.known);
        self.sources.retain(|uri, _| wanted.contains(uri));
        let new = wanted
            .into_iter()
            .filter(|uri| !self.sources.contains_key(uri))
            .collect();
        self.sources.extend(
            resolve(
                tx,
                self.room,
                self.agent,
                self.user,
                self.observed.as_ref().map(|o| o.run),
                new,
            )
            .await?,
        );
        validate_sources(
            &self.fields,
            &mut self.known,
            &self.sources,
            None,
            &mut self.issues,
        );
        let current = references(&self.fields, &self.known);
        self.sources.retain(|uri, _| current.contains(uri));
        Ok(single)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_answers_are_not_explicit_nulls() {
        let mut decision = json!({"values":{"note":null},"null_evidence":{"note":"no note"}});
        assert!(confirmed_absence(&decision, "note", "There is no note."));
        assert!(!confirmed_absence(&decision, "note", "Find my note."));
        decision["null_evidence"]["note"] = json!(" ");
        assert!(!confirmed_absence(&decision, "note", "Find my note."));
    }

    #[test]
    fn incorrect_dates_formats_and_stale_sources_only_clear_the_affected_fields() {
        let uri = "document://00000000-0000-4000-8000-000000000001";
        let fields = vec![
            json!({"name":"amount","type":"int","nullable":false}),
            json!({"name":"day","type":"date","nullable":false}),
            json!({"name":"text","type":"Document","document_format":"text","nullable":false}),
            json!({"name":"image","type":"File","mime_type":"image/*","nullable":false}),
        ];
        let mut issues = Map::new();
        let mut values = checked(
            &fields,
            serde_json::from_value(json!({
                "amount":0, "day":"2025-02-29", "text":uri, "image":uri
            }))
            .unwrap(),
            false,
            &mut issues,
        )
        .unwrap();
        let mut live = BTreeMap::from([(
            uri.to_owned(),
            json!({
                "media_type":"text/plain", "document_format":"text", "revision":1
            }),
        )]);
        validate_sources(&fields, &mut values, &live, None, &mut issues);
        assert_eq!(
            json!(values),
            json!({"amount":{"type":"int","value":0},"text":{"type":"Document","value":uri}})
        );
        assert_eq!(issues.len(), 2);
        let prior = json!(live);
        live.get_mut(uri).unwrap()["revision"] = json!(2);
        validate_sources(&fields, &mut values, &live, Some(&prior), &mut issues);
        assert_eq!(values.len(), 1);
        assert!(issues.contains_key("text"));
    }
}
