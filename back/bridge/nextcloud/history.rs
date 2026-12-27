//! Passive Talk history. Pagination counts raw events, including hidden system events.
use crate::app::messenger::remote::{Account, response_json};
use serde::Serialize;
use serde_json::Value;

#[derive(Serialize)]
pub(crate) struct Message {
    pub id: String,
    pub sender: String,
    pub(super) label: String,
    pub(super) text: String,
    pub(super) timestamp: i64,
    pub files: Vec<File>,
}

use crate::app::messenger::external_ingress::push::ReceivedFile as File;

fn field(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

fn kind(mime: &str) -> &'static str {
    let m = mime.to_ascii_lowercase();
    if m.starts_with("image/") {
        "image"
    } else if m.starts_with("audio/")
        || matches!(m.as_str(), "application/ogg" | "application/x-ogg")
    {
        "audio"
    } else if m.starts_with("video/") {
        "video"
    } else if m.starts_with("text/")
        || matches!(m.as_str(), "application/pdf" | "application/json")
        || [
            "word",
            "spreadsheet",
            "excel",
            "presentation",
            "document",
            "csv",
        ]
        .iter()
        .any(|part| m.contains(*part))
    {
        "document"
    } else {
        "other"
    }
}

pub(super) fn message(raw: &Value) -> Option<Message> {
    let id = field(&raw["id"]);
    let sender = field(&raw["actorId"]);
    let mut text = field(&raw["message"]);
    if id.is_empty()
        || raw["actorType"] == "bots"
        || raw["messageType"] == "system"
        || !field(&raw["systemMessage"]).is_empty()
        || raw["systemMessage"] == true
    {
        return None;
    }
    let mut files = Vec::new();
    if let Some(params) = raw["messageParameters"].as_object() {
        let mut labels = std::collections::BTreeMap::new();
        for (key, param) in params {
            let mut label = field(&param["name"]);
            if label.is_empty() {
                label = field(&param["id"])
            }
            if label.is_empty() {
                label = key.clone()
            }
            if field(&param["type"]).starts_with("user") || key.contains("mention") {
                label.insert(0, '@')
            }
            labels.insert(key.as_str(), label);
            if param["type"] == "file" {
                let mime = field(&param["mimetype"]);
                let path = field(&param["path"]);
                files.push(File {
                    // Never bind a long ID to another file by truncating it.
                    id: field(&param["id"]),
                    name: field(&param["name"]),
                    kind: kind(&mime),
                    mime,
                    url: (!path.is_empty()).then_some(path),
                    size: field(&param["size"]).parse().ok().filter(|n| *n >= 0),
                });
            }
        }
        // Substitute only tokens that occur in the original message. A name
        // may itself contain braces and must not trigger recursive expansion.
        static TOKEN: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
            regex::Regex::new(r"\{([^{}]+)\}").expect("Talk placeholder regex")
        });
        let mut cursor = 0;
        let mut rendered = String::new();
        for found in TOKEN.captures_iter(&text) {
            let Some(label) = labels.get(&found[1]) else {
                continue;
            };
            let span = found.get(0)?;
            let prefix = &text[cursor..span.start()];
            rendered
                .try_reserve(prefix.len().checked_add(label.len())?)
                .ok()?;
            rendered.push_str(prefix);
            rendered.push_str(label);
            cursor = span.end();
        }
        if cursor != 0 {
            rendered.try_reserve(text.len() - cursor).ok()?;
            rendered.push_str(&text[cursor..]);
            text = rendered;
        }
    }
    if text.is_empty() && files.is_empty() {
        return None;
    }
    Some(Message {
        id,
        sender,
        label: field(&raw["actorDisplayName"]),
        text,
        timestamp: field(&raw["timestamp"]).parse().unwrap_or_default(),
        files,
    })
}

pub(crate) async fn fetch(
    account: &Account,
    token: &str,
    limit: i64,
    cursor: Option<&str>,
) -> Option<(Vec<Message>, Option<String>)> {
    if limit <= 0 || token.is_empty() || matches!(token, "." | "..") {
        return None;
    }
    let mut url = url::Url::parse(&format!(
        "{}/ocs/v2.php/apps/spreed/api/v1/chat",
        account.base
    ))
    .ok()?;
    url.path_segments_mut().ok()?.push(token);
    let mut next = cursor
        .filter(|s| !s.is_empty())
        .unwrap_or("0")
        .trim()
        .parse::<u64>()
        .ok()?;
    let mut left = limit as usize;
    let mut messages = Vec::new();
    while left > 0 {
        let requested = left.min(200);
        url.query_pairs_mut()
            .clear()
            .append_pair("lookIntoFuture", "0")
            .append_pair("timeout", "30")
            .append_pair("limit", &requested.to_string());
        if next > 0 {
            url.query_pairs_mut()
                .append_pair("lastKnownMessageId", &next.to_string());
        }
        let request = account
            .client
            .get(url.clone())
            .basic_auth(account.value("login")?, Some(account.value("password")?))
            .header("OCS-APIRequest", "true")
            .header("Accept", "application/json");
        let response = crate::core::http::control_request_after(
            request, 20, std::time::Duration::from_secs(30),
        ).send().await.ok()?;
        if matches!(response.status().as_u16(), 304 | 404 | 204) {
            next = 0;
            break;
        }
        let returned = response
            .headers()
            .get("x-chat-last-given")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or_default();
        let data = response_json(response).await?;
        let ocs = &data["ocs"];
        if ocs["meta"]["status"] == "failure"
            || ocs["meta"]["statuscode"].as_u64().is_some_and(|n| n >= 400)
        {
            return None;
        }
        let batch = ocs["data"].as_array()?;
        messages.extend(batch.iter().filter_map(message));
        left = left.saturating_sub(batch.len());
        if batch.len() < requested || returned == 0 || returned == next {
            next = 0;
            break;
        }
        next = returned;
    }
    messages.sort_by_key(|m| m.timestamp);
    Some((messages, (next > 0).then(|| next.to_string())))
}

#[test]
fn talk_history_renders_mentions_and_references_without_downloading() {
    use serde_json::json;
    let mut raw = json!({"id":4,"actorId":"author","message":"{mention} {file}","messageParameters":{
      "mention":{"type":"user","name":"Reader"},
      "file":{"type":"file","name":"example.pdf","id":9,"path":"folder/example.pdf","size":"40","mimetype":"application/pdf"}
    }});
    let row = message(&raw).unwrap();
    assert_eq!(row.text, "@Reader example.pdf");
    assert_eq!(row.files[0].kind, "document");
    assert_eq!(row.files[0].size, Some(40));
    assert_eq!(row.files[0].url.as_deref(), Some("folder/example.pdf"));
    let heading = json!({"id":5,"actorId":"sample","message":"## {a}","messageParameters":{
        "a":{"name":"{b}"},"b":{"name":"not substituted"}
    }});
    assert_eq!(message(&heading).unwrap().text, "## {b}");
    let mut params = serde_json::Map::new();
    for i in 0..21 {
        params.insert(
            i.to_string(),
            json!({"type":"file","name":"x".repeat(513),"id":i,"mimetype":"m".repeat(256),
            "path":format!("Talk/{}/x", "a".repeat(2001))}),
        );
    }
    params.insert("long".into(), json!({"name":"y".repeat(1024)}));
    let large = message(
        &json!({"id":6,"actorId":"person","message":"{long}".repeat(16_385),
        "messageParameters":params}),
    )
    .unwrap();
    assert_eq!(large.text.len(), 16_385 * 1024);
    assert_eq!(large.files.len(), 21);
    assert_eq!(large.files[20].name.len(), 513);
    assert_eq!(large.files[20].mime.len(), 256);
    assert!(large.files[20].url.as_ref().unwrap().ends_with("/x"));
    for (field, value) in [
        ("actorType", "bots"),
        ("messageType", "system"),
        ("systemMessage", "joined"),
    ] {
        raw[field] = json!(value);
        assert!(message(&raw).is_none());
        raw[field] = Value::Null;
    }
}
