use super::*;
use chrono::{DateTime, NaiveDate, NaiveDateTime, SecondsFormat, Timelike, Utc};

pub(super) fn normalize_anchor(temporal: &mut Value) -> Result<(), ApiError> {
    if !temporal.is_null() {
        let canonical = crate::app::memory::canonical_anchor(temporal).ok_or_else(invalid)?;
        *temporal = serde_json::from_str(&canonical).map_err(|_| invalid())?;
    }
    Ok(())
}

fn timestamp(value: &Value) -> Result<Value, ApiError> {
    if value.is_null() {
        return Ok(Value::Null);
    }
    let text = value.as_str().unwrap_or_default();
    if let Ok(date) = DateTime::parse_from_rfc3339(text) {
        let format = if date.nanosecond() / 1000 == 0 {
            SecondsFormat::Secs
        } else {
            SecondsFormat::Micros
        };
        return Ok(json!(date.to_rfc3339_opts(format, true)));
    }
    if let Some(date) = [
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%dT%H:%M",
    ]
    .iter()
    .find_map(|fmt| NaiveDateTime::parse_from_str(text, fmt).ok())
    .or_else(|| {
        NaiveDate::parse_from_str(text, "%Y-%m-%d")
            .ok()?
            .and_hms_opt(0, 0, 0)
    }) {
        return Ok(json!(
            date.format(if date.nanosecond() / 1000 == 0 {
                "%Y-%m-%dT%H:%M:%S"
            } else {
                "%Y-%m-%dT%H:%M:%S%.6f"
            })
            .to_string()
        ));
    }
    let epoch = value
        .as_i64()
        .or_else(|| text.parse().ok())
        .ok_or_else(invalid)?;
    let date = if epoch.unsigned_abs() > 20_000_000_000 {
        DateTime::<Utc>::from_timestamp_millis(epoch)
    } else {
        DateTime::<Utc>::from_timestamp(epoch, 0)
    }
    .ok_or_else(invalid)?;
    let format = if date.nanosecond() == 0 {
        SecondsFormat::Secs
    } else {
        SecondsFormat::Micros
    };
    Ok(json!(date.to_rfc3339_opts(format, true)))
}

/// Relevant IDs and operation targets must exist in the frozen corpus.
/// Ranked IDs record retrieval diagnostics and may include other candidates.
pub(super) fn check(
    variable: &Value,
    context: &Value,
    parameters: &Value,
    output: &mut Value,
) -> Result<(), ApiError> {
    resolve(variable, context, parameters)?;
    let memories = parameters["existing_memories"]
        .as_array()
        .ok_or_else(invalid)?;
    let fields = output.as_object_mut().ok_or_else(invalid)?;
    for key in ["operations", "relevant_memory_ids"] {
        let entries = fields
            .get(key)
            .and_then(Value::as_array)
            .ok_or_else(invalid)?;
        for entry in entries {
            let target = if key == "operations" {
                entry.get("target_memory_id")
            } else {
                Some(entry)
            };
            if target.is_some_and(|id| !memories.iter().any(|m| m["id"] == *id)) {
                return Err(invalid());
            }
        }
    }
    Ok(())
}

pub(in crate::app::lab::datasets) fn resolve(
    variable: &Value,
    context: &Value,
    parameters: &Value,
) -> Result<Value, ApiError> {
    let work = parameters["source_kind"] == "work";
    let texts = if work {
        if !variable["work_trace"].is_object()
            || variable.as_object().is_none_or(|fields| fields.len() != 2)
        {
            return Err(invalid());
        }
        &variable["messages"]
    } else {
        variable
    };
    let texts = texts.as_array().ok_or_else(invalid)?;
    let speakers = context["speaker_context"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    if !speakers.is_empty() && speakers.len() != texts.len()
        || context["topic"].as_object().is_none_or(|v| v.is_empty())
    {
        return Err(invalid());
    }
    let mut messages = vec![];
    for (index, text) in texts.iter().enumerate() {
        let mut m = speakers.get(index).cloned().unwrap_or(json!({}));
        m["text"] = text.clone();
        messages.push(m);
    }
    let history = context["history"].as_array().cloned().unwrap_or_default();
    let native = json!({"source_kind":parameters["source_kind"],"topic":context["topic"],"current":messages,
        "work_trace":variable["work_trace"],"existing_memories":parameters["existing_memories"],"history":history});
    normalize_native(native)
}

/// Reuse the editor's conversion of historical messages for queued Lab runs.
pub(in crate::app::lab) fn normalize_native(mut native: Value) -> Result<Value, ApiError> {
    static INPUT: LazyLock<jsonschema::Validator> = LazyLock::new(|| {
        let schema: Value =
            serde_json::from_str(include_str!("../memory_input.json")).expect("Lab memory input");
        jsonschema::validator_for(&schema).expect("Memory extraction contract")
    });
    let fields = native.as_object_mut().ok_or_else(invalid)?;
    fields.retain(|name, _| {
        matches!(
            name.as_str(),
            "source_kind"
                | "source_at"
                | "timezone"
                | "topic"
                | "history"
                | "current"
                | "work_trace"
                | "existing_memories"
        )
    });
    fields.entry("source_at").or_insert(Value::Null);
    fields.entry("work_trace").or_insert(Value::Null);
    fields.entry("timezone").or_insert_with(|| {
        let zone = std::env::var("TZ")
            .ok()
            .and_then(|v| v.trim().parse::<chrono_tz::Tz>().ok())
            .unwrap_or(chrono_tz::UTC);
        json!(zone.to_string())
    });
    fields.entry("history").or_insert(json!([]));
    for key in ["current", "history"] {
        for message in fields
            .get_mut(key)
            .and_then(Value::as_array_mut)
            .ok_or_else(invalid)?
        {
            let agent = message["role"] == "assistant";
            let fields = message.as_object_mut().ok_or_else(invalid)?;
            fields.retain(|name, _| {
                matches!(
                    name.as_str(),
                    "occurred_at" | "speaker_kind" | "speaker_name" | "text" | "evidence"
                )
            });
            let occurred = fields.entry("occurred_at").or_insert(Value::Null);
            *occurred = timestamp(occurred)?;
            for item in fields
                .entry("evidence")
                .or_insert(json!([]))
                .as_array_mut()
                .ok_or_else(invalid)?
            {
                let evidence = item.as_object_mut().ok_or_else(invalid)?;
                evidence.retain(|name, _| {
                    matches!(
                        name.as_str(),
                        "ref"
                            | "kind"
                            | "message_id"
                            | "uri"
                            | "text"
                            | "version"
                            | "coverage"
                            | "locator"
                    )
                });
                evidence.entry("uri").or_insert(Value::Null);
                evidence.entry("locator").or_insert(Value::Null);
                evidence.entry("text").or_insert(json!(""));
                evidence.entry("version").or_insert(json!({}));
                evidence.entry("coverage").or_insert(json!({}));
            }
            fields
                .entry("speaker_kind")
                .or_insert(json!(if agent { "AI" } else { "human" }));
            fields.entry("speaker_name").or_insert(json!(if agent {
                "Agent"
            } else {
                "Participant"
            }));
        }
    }
    let memories = fields
        .entry("existing_memories")
        .or_insert(json!([]))
        .as_array_mut()
        .ok_or_else(invalid)?;
    for item in memories {
        let fields = item.as_object_mut().ok_or_else(invalid)?;
        fields.retain(|name, _| {
            matches!(
                name.as_str(),
                "id" | "title"
                    | "content"
                    | "keywords"
                    | "score"
                    | "temporal"
                    | "revision"
                    | "can_enrich"
            )
        });
        fields.entry("keywords").or_insert(json!([]));
        fields.entry("score").or_insert(json!(0.0));
        normalize_anchor(fields.entry("temporal").or_insert(Value::Null))?;
        fields.entry("revision").or_insert(Value::Null);
        fields.entry("can_enrich").or_insert(json!(false));
    }
    if !INPUT.is_valid(&native) {
        return Err(invalid());
    }
    Ok(native)
}

#[test]
fn legacy_memory_messages_keep_their_author_when_replayed() {
    let input = json!({"source_kind":"conversation_round","timezone":"UTC","topic":{"title":"Garden"},
        "current":[{"role":"assistant","text":"Garden opens at ten."}]});
    let normalized = normalize_native(input).unwrap();
    assert_eq!(normalized["current"][0]["speaker_kind"], "AI");
    assert_eq!(normalized["timezone"], "UTC");
    assert_eq!(normalized["existing_memories"], json!([]));
    assert_eq!(normalize_native(normalized.clone()).unwrap(), normalized);
}

#[test]
fn memory_evidence_rejects_foreign_ids_and_incomplete_speakers() {
    let validate = |speakers: Value, ids: Value| {
        super::validate("memory_extraction",
        serde_json::from_value(json!({"variable_value":["hello","world"],"context":{"topic":{"title":"Trip"},"speaker_context":speakers}})).unwrap(),
        json!({"relevant_memory_ids":ids}),&json!({"source_kind":"conversation_round","existing_memories":[]}))
    };
    assert!(validate(json!([]), json!([])).is_ok());
    assert!(validate(json!([{"role":"assistant"}]), json!([])).is_err());
    assert!(validate(json!([]), json!(["foreign"])).is_err());
}

#[test]
fn ranking_is_diagnostic_and_does_not_authorize_link_targets() {
    let save = |output: Value| {
        let input = serde_json::from_value(
            json!({"variable_value":["hello"],"context":{"topic":{"title":"Trip"}}}),
        )
        .unwrap();
        super::validate(
            "memory_extraction",
            input,
            output,
            &json!({"source_kind":"conversation_round","existing_memories":[]}),
        )
    };
    let (_, saved) = save(json!({"ranked_memory_ids":["absent"],"operations":[{"action":"CREATE","extra":1}],"extra":true})).unwrap();
    assert_eq!(saved["ranked_memory_ids"], json!(["absent"]));
    assert_eq!(saved["relevant_memory_ids"], json!([]));
    assert_eq!(saved["operations"][0]["future_utility"], "low");
    assert_eq!(saved["operations"][0]["evidence_refs"], json!([]));
    assert!(saved["operations"][0].get("extra").is_none());
    assert!(saved.get("extra").is_none());
    assert!(save(json!({"ranked_memory_ids":["absent"],"operations":[{"action":"LINK","target_memory_id":"absent"}]})).is_err());
    assert!(save(json!({"ranked_memory_ids":[true]})).is_err());
    assert!(save(json!({"operations":[{}]})).is_err());
    assert!(
        save(json!({"operations":[{"action":"CREATE","temporal":{"month":2,"day":30}}]})).is_err()
    );
}
