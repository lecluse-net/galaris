//! Side-effect-free Dream retention over the case snapshot.
use crate::app::lab::datasets::case_edit;
use caseless::Caseless;
use regex::Regex;
use serde_json::{Value, json};
use std::{collections::HashSet, sync::LazyLock};
use unicode_normalization::{UnicodeNormalization, char::canonical_combining_class};
use uuid::Uuid;

fn fold(text: &str) -> String {
    text.chars().default_case_fold().collect()
}

fn words(text: &str) -> HashSet<String> {
    fold(text)
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| s.chars().count() > 2)
        .map(str::to_owned)
        .collect()
}

pub(super) fn rank(input: &Value, config: &Value) -> Option<Vec<Value>> {
    if input["topic"].as_object()?.is_empty() || input["current"].as_array()?.is_empty() {
        return None;
    }
    let mut source = HashSet::new();
    for field in ["history", "current"] {
        for message in input[field].as_array()? {
            source.extend(words(message["text"].as_str()?));
        }
    }
    for field in ["work_trace", "topic"] {
        if !input[field].is_null() {
            source.extend(words(&input[field].to_string()));
        }
    }
    let title_weight = config["title_weight"].as_f64().unwrap_or(3.);
    let content_weight = config["content_weight"].as_f64().unwrap_or(1.);
    let mut ranked = Vec::new();
    for (index, m) in input["existing_memories"]
        .as_array()?
        .iter()
        .enumerate()
    {
        let id = m["id"].as_str()?;
        let title = m["title"].as_str()?;
        let title_tokens = words(title);
        let mut body = words(m["content"].as_str()?);
        for keyword in m["keywords"].as_array()? {
            body.extend(words(keyword.as_str()?));
        }
        let denominator = source
            .iter()
            .chain(&title_tokens)
            .chain(&body)
            .collect::<HashSet<_>>()
            .len()
            .max(1);
        let score = (title_weight * source.intersection(&title_tokens).count() as f64
            + content_weight * source.intersection(&body).count() as f64)
            / denominator as f64
            - index as f64 * 1e-9;
        let mut candidate = m.clone();
        candidate["score"] = json!(score);
        ranked.push((score, fold(title), id, candidate));
    }
    ranked.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)).then(a.2.cmp(b.2)));
    let limit = config["ranking_limit"].as_u64().unwrap_or(10).clamp(1, 10) as usize;
    Some(
        ranked
            .into_iter()
            .take(limit)
            .map(|(_, _, _, m)| m)
            .collect(),
    )
}

fn reference(raw: &str) -> Option<String> {
    let (scheme, id) = raw.split_once("://")?;
    match scheme {
        "document" | "memory" => Some(format!("{scheme}://{}", Uuid::parse_str(id).ok()?)),
        "galaris" => {
            let agent = id.strip_prefix("agent/")?;
            (!agent.is_empty()
                && !agent.starts_with('0')
                && agent.bytes().all(|b| b.is_ascii_digit()))
            .then(|| raw.to_owned())
        }
        _ => None,
    }
}

fn fact(value: &mut Value) -> Option<()> {
    static BREAK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\s-]+").unwrap());
    let predicate = fold(value["predicate"].as_str()?)
        .nfkd()
        .filter(|c| canonical_combining_class(*c) == 0)
        .collect::<String>();
    value["predicate"] = json!(BREAK.replace_all(predicate.trim(), "_"));
    if let Some(subject) = value.get_mut("subject_ref") {
        if !subject.as_str()?.is_empty() {
            *subject = json!(reference(subject.as_str()?)?);
        }
    }
    let raw = value.get_mut("value")?;
    if let Some(text) = raw.as_str() {
        let text = text.trim();
        if text.is_empty() {
            return None;
        }
        *raw = json!(text);
    } else if raw.is_object() {
        let uri = reference(raw["ref"].as_str()?)?;
        raw["ref"] = json!(uri);
    }
    Some(())
}

// A malformed operation rejects this entire attempt. Filtering valid but
// inapplicable operations happens only once a complete response is parsed.
pub(super) fn parse(text: &str) -> Option<Vec<Value>> {
    let mut raw = serde_json::from_str::<Value>(text).ok()?;
    let entries = raw
        .as_object_mut()?
        .remove("operations")
        .unwrap_or(json!([]));
    let mut normalized = Vec::new();
    let mut enriched = HashSet::new();
    for mut item in entries.as_array()?.iter().cloned() {
        let action = match item["action"].as_str() {
            Some(action) => action.trim().to_uppercase(),
            None if item.get("target_memory_id").is_some() => "LINK".into(),
            None if item.get("title").is_some() || item.get("content").is_some() => "CREATE".into(),
            _ => return None,
        };
        if action == "IGNORE" {
            continue;
        }
        if action == "ENRICH" && !enriched.insert(item["target_memory_id"].as_str()?.to_owned()) {
            return None;
        }
        if action != "LINK" {
            fact(item.get_mut("fact")?)?;
        }
        item["action"] = json!(action);
        normalized.push(item);
    }
    let mut output =
        case_edit::validate_output("memory_extraction", json!({"operations":normalized})).ok()?;
    Some(std::mem::take(output["operations"].as_array_mut()?))
}

pub(super) fn filter(input: &Value, mut operations: Vec<Value>) -> Value {
    let memories = input["existing_memories"].as_array().unwrap();
    let messages = input["current"].as_array().unwrap();
    let human = messages
        .iter()
        .any(|message| message["speaker_kind"] == "human");
    let evidence: HashSet<_> = messages
        .iter()
        .flat_map(|message| message["evidence"].as_array().into_iter().flatten())
        .filter(|part| {
            part["kind"] != "attachment"
                && part["text"].as_str().is_some_and(|text| !text.is_empty())
        })
        .filter_map(|part| part["ref"].as_str())
        .collect();
    let mut linked = HashSet::new();
    let mut facts = HashSet::new();
    operations.retain(|op| {
        if op["evidence_refs"].as_array().is_some_and(|refs| {
            refs.iter()
                .any(|r| !r.as_str().is_some_and(|id| evidence.contains(id)))
        }) {
            return false;
        }
        if op["action"] != "CREATE" {
            let Some(target) = memories
                .iter()
                .rev()
                .find(|m| m["id"] == op["target_memory_id"])
            else {
                return false;
            };
            if op["action"] == "LINK" {
                return linked.insert(target["id"].as_str().unwrap());
            }
            if op["action"] == "ENRICH"
                && (target["can_enrich"] != true
                    || target["revision"] != op["expected_revision"]
                    || target["temporal"] != op["temporal"])
            {
                return false;
            }
        }
        if op["retention_reason"] == "unspecified" || op["future_utility"] != "high" {
            return false;
        }
        if !facts.insert((op["fact"].to_string(), op["temporal"].to_string())) {
            return false;
        }
        human
            || !matches!(
                op["retention_reason"].as_str(),
                Some(
                    "explicit_user_preference"
                        | "stable_personal_fact"
                        | "explicit_correction"
                        | "durable_relationship"
                )
            )
    });
    let ids = memories.iter().map(|m| &m["id"]).collect::<Vec<_>>();
    json!({"operations":operations,"relevant_memory_ids":[],"ranked_memory_ids":ids})
}

#[cfg(test)]
mod tests {
    use super::*;
    fn corpus() -> Value {
        json!({"topic":{"title":"garden"},"current":[{"speaker_kind":"human","text":"Garden hours","evidence":[{"kind":"attachment","text":"hours","ref":"file"}]}],"history":[],
        "existing_memories":[
            {"id":"A","title":"Other","content":"garden","keywords":[]},
            {"id":"B","title":"Garden hours","content":"Summer","keywords":[],"revision":3,"can_enrich":true}
        ]})
    }
    #[test]
    fn ranking_precedes_truncation_and_limits_retained_provenance() {
        let mut input = corpus();
        let mut candidates = (0..11).map(|i| {
            json!({"id":format!("early-{i}"), "title":"Other", "content":"Summer", "keywords":[]})
        }).collect::<Vec<_>>();
        candidates.extend(
            input["existing_memories"]
                .as_array()
                .unwrap()
                .iter()
                .cloned(),
        );
        input["existing_memories"] = json!(candidates);
        let ranked = rank(&input, &json!({"ranking_limit":1})).unwrap();
        assert_eq!(ranked[0]["id"], "B");
        input["existing_memories"] = json!(ranked);
        let ops=parse(r#"{"operations":[{"action":"ignore"},{"target_memory_id":"A"},{"target_memory_id":"B","evidence_refs":["file"]},{"action":" link ","target_memory_id":"B"},{"target_memory_id":"B"}]}"#).unwrap();
        let result = filter(&input, ops);
        assert_eq!(result["ranked_memory_ids"], json!(["B"]));
        assert_eq!(
            result["operations"],
            json!([{"target_memory_id":"B","action":"LINK","reason":"","evidence_refs":[]}])
        );
    }
    #[test]
    fn memory_retains_every_well_formed_operation_and_long_evidence() {
        let detail = "é".repeat(9000);
        let operations = (0..13).map(|i| {
            json!({"action":"LINK","target_memory_id":format!("memory-{i}"),"reason":detail})
        }).collect::<Vec<_>>();
        let output = parse(&json!({"operations":operations}).to_string()).unwrap();
        assert_eq!(output.len(), 13);
        assert_eq!(output[12]["reason"], detail);
    }

    #[test]
    fn invalid_facts_reject_the_attempt_and_unusable_revisions_are_skipped() {
        for raw in [
            r#"{"operations":[]} trailing"#,
            r#"{"operations":[{"action":"CREATE"}]}"#,
            r#"{"operations":[{"action":"CREATE","fact":{"value":{"ref":"file://m"},"predicate":"color"}}]}"#,
        ] {
            assert!(parse(raw).is_none());
        }
        let mut input = corpus();
        let mut op = json!({"action":"ENRICH","expected_revision":2,"target_memory_id":"B","retention_reason":"explicit_user_preference","future_utility":"high","fact":{"predicate":"Couleur préférée","value":" vert "}});
        let saved = |input: &Value, op: &Value| {
            filter(
                input,
                parse(&json!({"operations":[op]}).to_string()).unwrap(),
            )
        };
        assert_eq!(saved(&input, &op)["operations"], json!([]));
        op["expected_revision"] = json!(3);
        assert_eq!(
            saved(&input, &op)["operations"][0]["fact"]["predicate"],
            "couleur_preferee"
        );
        input["current"][0]["speaker_kind"] = json!("AI");
        assert_eq!(saved(&input, &op)["operations"], json!([]));
    }
}
