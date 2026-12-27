//! Compact prompt for an evaluated dispatcher. Historical messages arrive
//! through the evaluation DTO, while the current message keeps its raw data.
use super::{INVALID, InferenceError, Value, text};
use chrono::{DateTime, Utc};
use chrono_tz::Tz;

fn compact(raw: &str, history: bool) -> String {
    let source = if history {
        let mut clean = String::new();
        for (index, part) in raw.split("```").enumerate() {
            clean.push_str(if index % 2 == 0 {
                part
            } else {
                "[code block omitted]"
            });
        }
        clean
    } else {
        raw.to_owned()
    };
    source.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn display(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

fn author(data: &Value, current: bool) -> String {
    if current && !data["sender_contact_label"].is_null() {
        let label = display(&data["sender_contact_label"])
            .replace('|', "/")
            .replace(']', ")")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let label = if label.is_empty() {
            "Interlocutor"
        } else {
            &label
        };
        let id = display(&data["sender_contact_id"]);
        return if id.is_empty() {
            label.to_owned()
        } else {
            format!("{label} (contact:{id})")
        };
    }
    if current {
        for key in [
            "sender.display_name",
            "sender.id",
            "sender_display_name",
            "sender_external_id",
        ] {
            let value = display(&data[key]);
            if !value.is_empty() {
                return value;
            }
        }
    }
    for key in ["display_name", "id"] {
        let value = display(&data["sender"][key]);
        if !value.is_empty() {
            return value;
        }
    }
    "Interlocutor".into()
}

fn line(message: &Value, body: &str, current: bool, zone: Tz) -> Result<String, InferenceError> {
    let epoch = |v: &Value| {
        v.as_i64()
            .or_else(|| v.as_str()?.trim().parse().ok())
            .unwrap_or_default()
    };
    let mut time = if current {
        epoch(&message["timestamp"])
    } else {
        0
    };
    if time == 0 {
        time = epoch(&message["time"]);
    }
    let who = author(message, current);
    let content = compact(body, !current);
    if time > 0 {
        let timestamp = DateTime::<Utc>::from_timestamp(time, 0)
            .ok_or(INVALID)?
            .with_timezone(&zone);
        let role = if current && message["sender_is_ai"] == true {
            "AI"
        } else {
            "human"
        };
        Ok(format!(
            "[{} | {who} | {role}] {content}",
            timestamp.format("%Y-%m-%d %H:%M")
        ))
    } else {
        Ok(format!("{who}: {content}"))
    }
}

fn current_message(data: &Value) -> String {
    let mut body = text(&data["text"]).to_owned();
    for file in data["attachments"].as_array().into_iter().flatten() {
        let uri = text(&file["uri"]);
        if uri.is_empty() {
            continue;
        }
        let name = text(&file["name"]);
        let name = if name.is_empty() { "file" } else { name };
        body.push_str(&format!("\n[file: {name}] {uri}"));
    }
    for uri in data["resource_uris"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        if !uri.is_empty() && !body.contains(uri) {
            body.push_str("\n[file] ");
            body.push_str(uri);
        }
    }
    body
}

pub(super) fn render(native: &Value) -> Result<String, InferenceError> {
    let zone = std::env::var("TZ")
        .ok()
        .and_then(|tz| tz.trim().parse::<Tz>().ok())
        .unwrap_or(chrono_tz::UTC);
    in_zone(native, zone)
}

fn in_zone(native: &Value, zone: Tz) -> Result<String, InferenceError> {
    let data = &native["data"];
    let messages = native["messages"].as_array().ok_or(INVALID)?;
    let mut id = display(&data["id"]);
    if id.is_empty() {
        id = display(&data["message_id"]);
    }
    let mut previous = Vec::new();
    for (index, m) in messages.iter().enumerate() {
        let body = text(&m["text"]);
        if body.is_empty()
            || (!id.is_empty() && display(&m["id"]) == id)
            || (index + 1 == messages.len()
                && (native["message_platform"] == "openai" || body == text(&native["objective"])))
        {
            continue;
        }
        previous.push(format!("- {}", line(m, body, false, zone)?));
    }
    let mut blocks = Vec::new();
    if !previous.is_empty() {
        blocks.push(format!("<history>\n{}\n</history>", previous.join("\n")));
    }
    blocks.push(format!(
        "<current_message>\n{}\n</current_message>",
        line(data, &current_message(data), true, zone)?
    ));
    let mut prompt = format!(
        "<conversation_context>\n{}\n</conversation_context>",
        blocks.join("\n\n")
    );
    let shared = native["shared_context"].as_str().unwrap_or_default();
    if !shared.is_empty() {
        prompt.push_str("\n\n");
        prompt.push_str(shared);
    }
    Ok(prompt)
}

#[test]
fn evaluation_history_retains_delivery_context_and_omits_prior_code() {
    use serde_json::json;
    let messages = (0..=21).map(|id| json!({"id":id, "text":format!("Message {id}")})).collect::<Vec<_>>();
    let history = in_zone(
        &json!({"messages":messages, "data":{"id":21, "text":"Current"}}),
        chrono_tz::UTC,
    ).unwrap();
    let lines = history.lines().filter(|line| line.starts_with("- ")).collect::<Vec<_>>();
    assert_eq!(lines.len(), 21);
    for (index, line) in lines.iter().enumerate() {
        assert_eq!(*line, format!("- Interlocutor: Message {index}"));
    }
    let input = json!({"messages":[
        {"text":"Earlier   message```sample```","time":1699999900,"sender":{"display_name":"Sam","agent_id":4},"role":"assistant"},
        {"text":"unfinished ```code","timestamp":1699999900,"role":"assistant"}],
        "data":{"text":"Test  A\n```current```","timestamp":1700000000,"sender_is_ai":true,"sender_contact_label":"Synthetic","sender_contact_id":"abc","attachments":[{"name":"sample.txt","uri":"chat://room/abc"}],"resource_uris":["chat://room/abc","data://def"]}});
    assert_eq!(
        in_zone(&input, chrono_tz::UTC).unwrap(),
        "<conversation_context>\n<history>\n- [2023-11-14 22:11 | Sam | human] Earlier message[code block omitted]\n- Interlocutor: unfinished [code block omitted]\n</history>\n\n<current_message>\n[2023-11-14 22:13 | Synthetic (contact:abc) | AI] Test A ```current``` [file: sample.txt] chat://room/abc [file] data://def\n</current_message>\n</conversation_context>"
    );
    assert_eq!(
        compact(&"é".repeat(501), true),
        "é".repeat(501)
    );
}
