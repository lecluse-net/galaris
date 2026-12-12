//! Rehydrate the WorkMessage view of a Lab input. The original, editable
//! message_context is preserved in the separate input response.
use super::{INVALID, InferenceError, Uuid, Value, empty_message, json};
use std::collections::{HashMap, HashSet};
use std::fmt::Write;

fn uuid(value: &Value) -> Option<Uuid> {
    Uuid::parse_str(value.as_str()?).ok()
}

fn external(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

fn attachment_prefix(message: &Value) -> Option<String> {
    let service = message["service_code"].as_str()?.trim();
    let room = message["room_external_id"].as_str()?.trim();
    if room.is_empty()
        || !service.starts_with(|c: char| c.is_ascii_lowercase())
        || !service.bytes().all(|c| {
            c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'+' | b'.' | b'-')
        })
        || matches!(
            service,
            "console" | "document" | "galaris" | "memory" | "messenger" | "resource" | "workspace"
        )
    {
        return None;
    }
    let mut prefix = format!("{service}://");
    for byte in room.bytes() {
        if byte.is_ascii_alphanumeric() || b"!$&'()*+,-.;=@_~:".contains(&byte) {
            prefix.push(char::from(byte));
        } else {
            write!(&mut prefix, "%{byte:02X}").ok()?;
        }
    }
    Some(prefix)
}

fn files(message: &mut Value, remaining: &mut usize) -> Result<(), InferenceError> {
    let mut seen = HashSet::new();
    let mut ids = message["file_ids"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(uuid)
        .filter(|id| seen.insert(*id))
        .collect::<Vec<_>>();
    let mut records = HashMap::new();
    for (index, file) in message["attachments"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
    {
        if !file.is_object() {
            continue;
        }
        let Some(id) = uuid(&file["local_id"])
            .or_else(|| uuid(&file["id"]))
            .or_else(|| uuid(&message["file_ids"][index]))
        else {
            continue;
        };
        if seen.insert(id) {
            ids.push(id);
        }
        records.entry(id).or_insert(file);
    }
    let prefix = attachment_prefix(message);
    if let Some(base) = &prefix {
        // A single room locator can otherwise expand once for every UUID.
        *remaining = remaining
            .checked_sub(base.len().saturating_mul(ids.len()))
            .ok_or(INVALID)?;
    }
    let mut attachments = Vec::new();
    for id in &ids {
        let file = records.get(id).copied().unwrap_or(&Value::Null);
        let uri = prefix
            .as_ref()
            .map(|base| format!("{base}/{id}"))
            .unwrap_or_else(|| {
                file["uri"]
                    .as_str()
                    .filter(|uri| {
                        !uri.split(':')
                            .next()
                            .is_some_and(|s| s.eq_ignore_ascii_case("messenger"))
                    })
                    .unwrap_or_default()
                    .to_owned()
            });
        let size = if file["size"].is_null() {
            &file["size_bytes"]
        } else {
            &file["size"]
        };
        let size = size
            .as_i64()
            .or_else(|| size.as_str()?.trim().parse().ok())
            .or_else(|| size.as_bool().map(i64::from))
            .or_else(|| size.as_f64().map(|v| v as i64));
        let mime = file["mime"]
            .as_str()
            .filter(|s| !s.is_empty())
            .or_else(|| file["mime_type"].as_str())
            .unwrap_or_default();
        attachments.push(json!({"id":id,"uri":uri,"name":file["name"].as_str().unwrap_or_default(),"mime":mime,"size":size,"kind":file["kind"].as_str().unwrap_or("other")}));
    }
    message["file_ids"] = json!(ids);
    message["attachments"] = Value::Array(attachments);
    Ok(())
}

pub(super) fn message(
    text: &Value,
    metadata: &Value,
    remaining: &mut usize,
) -> Result<Value, InferenceError> {
    let mut message = empty_message();
    if let Some(fields) = metadata.as_object() {
        let legacy = ![
            "messenger_message_id",
            "external_message_id",
            "sender_external_id",
            "sender_display_name",
            "sender_agent_id",
            "sender_is_ai",
            "room_id",
            "room_external_id",
            "file_ids",
            "timestamp",
        ]
        .iter()
        .any(|key| fields.contains_key(*key));
        for (field, value) in fields {
            if message.get(field).is_some()
                && (!legacy
                    || matches!(
                        field.as_str(),
                        "platform"
                            | "service_id"
                            | "service_code"
                            | "sender_contact_id"
                            | "sender_contact_label"
                            | "resource_uris"
                            | "attachments"
                    ))
            {
                message[field] = value.clone();
            }
        }
        if legacy {
            let sender = &metadata["sender"];
            message["external_message_id"] = json!(external(&metadata["id"]));
            message["sender_id"] = json!(uuid(&sender["local_id"]));
            message["sender_external_id"] = json!(external(&sender["id"]));
            message["sender_display_name"] =
                json!(sender["display_name"].as_str().unwrap_or_default());
            if !sender["agent_id"].is_null() {
                let id = &sender["agent_id"];
                message["sender_agent_id"] = json!(
                    id.as_i64()
                        .or_else(|| id.as_str()?.trim().parse().ok())
                        .ok_or(INVALID)?
                );
            }
            message["sender_is_ai"] = json!(
                sender["is_ai"] == true
                    || message["sender_agent_id"]
                        .as_i64()
                        .is_some_and(|id| id != 0)
            );
            if !metadata["time"].is_null() {
                let time = &metadata["time"];
                message["timestamp"] = json!(
                    time.as_i64()
                        .or_else(|| time.as_str()?.parse().ok())
                        .ok_or(INVALID)?
                );
            }
        }
        files(&mut message, remaining)?;
    }
    message["text"] = text.clone();
    Ok(message)
}
