//! Normalize stored message snapshots, including historical submissions. Provider
//! IDs identify messages, but only a local UUID may identify a stored file.
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use super::LaunchError;

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Snapshot {
    messenger_message_id: Option<Uuid>,
    external_message_id: String,
    platform: String,
    service_id: Option<i32>,
    service_code: String,
    sender_id: Option<Uuid>,
    sender_external_id: String,
    sender_display_name: String,
    sender_contact_id: Option<Uuid>,
    sender_contact_label: Option<String>,
    sender_agent_id: Option<i32>,
    sender_is_ai: bool,
    recipient_id: Option<Uuid>,
    recipient_external_id: String,
    room_id: Option<Uuid>,
    room_external_id: String,
    #[serde(default = "group")]
    room_kind: String,
    text: String,
    resource_uris: Vec<String>,
    file_ids: Vec<Uuid>,
    attachments: Vec<Attachment>,
    reply_to_external_id: Option<String>,
    timestamp: i64,
}

fn group() -> String {
    "group".into()
}

#[derive(Serialize, Deserialize)]
struct Attachment {
    id: Uuid,
    #[serde(default)]
    uri: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    mime: String,
    size: Option<i64>,
    #[serde(default = "other")]
    kind: String,
}

fn other() -> String {
    "other".into()
}

fn uuid(value: &Value) -> Option<Uuid> {
    value.as_str().and_then(|v| v.parse().ok())
}

fn encoded_room(service: &str, room: &str) -> Option<String> {
    let service = service.trim();
    let room = room.trim();
    if room.is_empty()
        || !service.starts_with(|c: char| c.is_ascii_lowercase())
        || !service
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"+.-".contains(&b))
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
            prefix.push(byte as char);
        } else {
            write!(&mut prefix, "%{byte:02X}").expect("write to string");
        }
    }
    Some(prefix)
}

fn legacy(source: &Value) -> Value {
    let external = |v: &Value| match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        _ => v.to_string(),
    };
    let sender = &source["sender"];
    let room = &source["room"];
    json!({
        "messenger_message_id":uuid(&source["local_id"]),
        "external_message_id":external(&source["id"]),
        "platform":external(&source["platform"]),"service_id":source["service_id"],
        "service_code":external(&source["service_code"]),
        "sender_id":uuid(&sender["local_id"]),"sender_external_id":external(&sender["id"]),
        "sender_display_name":external(&sender["display_name"]),
        "sender_contact_id":source["sender_contact_id"],"sender_contact_label":source["sender_contact_label"],
        "sender_agent_id":sender["agent_id"],"sender_is_ai":sender["is_ai"]==true || !sender["agent_id"].is_null(),
        "recipient_id":uuid(&source["recipient"]["local_id"]),
        "recipient_external_id":external(&source["recipient"]["id"]),
        "room_id":uuid(&room["local_id"]),"room_external_id":external(&room["id"]),
        "room_kind":room["kind"].as_str().unwrap_or("group"),
        "text":external(&source["text"]),"resource_uris":source["resource_uris"].as_array().cloned().unwrap_or_default(),
        "reply_to_external_id":source["reply_to"],"timestamp":source["time"].as_i64().unwrap_or_default(),
    })
}

fn snapshot(source: &Value) -> Result<Snapshot, LaunchError> {
    if !source.is_object() {
        return Err(LaunchError::InvalidInput);
    }
    let mut fields = if [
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
    .any(|k| source.get(*k).is_some())
    {
        source.clone()
    } else {
        legacy(source)
    };
    fields["attachments"] = json!([]);
    fields["file_ids"] = json!([]);
    let mut message: Snapshot =
        serde_json::from_value(fields).map_err(|_| LaunchError::InvalidInput)?;
    let prefix = encoded_room(&message.service_code, &message.room_external_id);
    let mut seen = BTreeSet::new();
    let slots: Vec<_> = source["file_ids"]
        .as_array()
        .into_iter()
        .flatten()
        .map(uuid)
        .collect();
    message.file_ids.extend(
        slots
            .iter()
            .flatten()
            .copied()
            .filter(|id| seen.insert(*id)),
    );
    let mut metadata = BTreeMap::new();
    for (index, file) in source["attachments"]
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
            .or_else(|| slots.get(index).copied().flatten())
        else {
            continue;
        };
        if metadata.contains_key(&id) {
            continue;
        }
        let mut item = file.clone();
        item["id"] = json!(id);
        item["mime"] = json!(
            file["mime"]
                .as_str()
                .filter(|s| !s.is_empty())
                .or_else(|| file["mime_type"].as_str())
                .unwrap_or_default()
        );
        if item["size"].is_null() {
            item["size"] = file["size_bytes"].clone();
        }
        let attachment: Attachment =
            serde_json::from_value(item).map_err(|_| LaunchError::InvalidInput)?;
        if seen.insert(id) {
            message.file_ids.push(id);
        }
        metadata.insert(id, attachment);
    }
    for &id in &message.file_ids {
        let mut file = metadata.remove(&id).unwrap_or_else(|| Attachment {
            id,
            uri: String::new(),
            name: String::new(),
            mime: String::new(),
            size: None,
            kind: other(),
        });
        if let Some(prefix) = &prefix {
            file.uri = format!("{prefix}/{id}");
        } else if file
            .uri
            .split("://")
            .next()
            .is_some_and(|s| s.eq_ignore_ascii_case("messenger"))
        {
            file.uri.clear();
        }
        message.attachments.push(file);
    }
    Ok(message)
}

pub(in crate::app::work) fn normalize(messages: &[Value]) -> Result<Value, LaunchError> {
    let rows = messages
        .iter()
        .map(snapshot)
        .collect::<Result<Vec<_>, _>>()?;
    Ok(json!(rows))
}

#[test]
fn historical_files_keep_local_identity_and_service_uri() {
    let id = Uuid::new_v4();
    let result=normalize(&[
        json!({"file_ids":[id,id],"attachments":[{"id":"provider","mime_type":"text/plain","size_bytes":7}],
            "service_code":"sample","room_external_id":"One / Two"}),
        json!({"sender":{"id":"remote","agent_id":4},"attachments":[{"local_id":id,"uri":"messenger://stale"}]}),
    ]).unwrap();
    assert_eq!(result[0]["file_ids"], json!([id]));
    assert_eq!(
        result[0]["attachments"][0]["uri"],
        format!("sample://One%20%2F%20Two/{id}")
    );
    assert_eq!(result[0]["attachments"][0]["size"], 7);
    assert_eq!(result[1]["sender_is_ai"], true);
    assert_eq!(result[1]["attachments"][0]["uri"], "");
}
