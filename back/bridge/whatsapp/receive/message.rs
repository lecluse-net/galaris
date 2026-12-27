use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde_json::Value;

use super::external_ingress::{ObservedText, RoomKind, push::Media};

pub(in crate::bridge::whatsapp) fn identifier(raw: &Value) -> Option<String> {
    match raw {
        Value::String(s) if !s.trim().is_empty() => Some(s.clone()),
        Value::Number(n) => n.as_u64().map(|value| value.to_string()),
        _ => None,
    }
}

pub(in crate::bridge::whatsapp) fn scoped_id(raw: &str) -> bool {
    let Some((country, value)) = raw.split_once('.') else {
        return false;
    };
    let id = value.strip_prefix("ENT.").unwrap_or(value);
    country.len() == 2
        && country.bytes().all(|c| c.is_ascii_alphabetic())
        && !id.is_empty()
        && id.bytes().all(|c| c.is_ascii_alphanumeric())
}

fn address(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if scoped_id(raw) {
        return Some(raw.to_owned());
    }
    // A provider-scoped user ID must never collapse to a different user's
    // phone number when matching the configured list or the delivery proof.
    if raw.chars().any(|c| c.is_alphabetic()) {
        return None;
    }
    let digits: String = raw.chars().filter(char::is_ascii_digit).collect();
    (!digits.is_empty()).then_some(digits)
}

fn peer(number: &Value, scoped: &Value) -> Option<String> {
    if let Some(raw) = identifier(number) {
        address(&raw)
    } else {
        scoped.as_str().filter(|s| scoped_id(s)).map(str::to_owned)
    }
}

pub(super) fn contacts(value: &Value) -> BTreeMap<String, &str> {
    value["contacts"].as_array().into_iter().flatten().filter_map(|item| {
        Some((peer(&item["wa_id"], &item["user_id"])?, item["profile"]["name"].as_str()?))
    }).collect()
}

pub(super) struct Observation {
    sender: String,
    id: String,
    text: String,
    reply: Option<String>,
    time: DateTime<Utc>,
    media: Option<Media>,
}

impl Observation {
    pub(super) fn observed<'a>(
        &'a mut self,
        number: &'a str,
        contacts: &'a BTreeMap<String, &str>,
    ) -> (ObservedText<'a>, Option<Media>) {
        (ObservedText {
            remote_id: &self.id,
            room_id: &self.sender,
            room_label: "",
            room_kind: RoomKind::Direct,
            sender_id: &self.sender,
            sender_label: contacts.get(&self.sender).copied().unwrap_or_default(),
            sender_profile: &Value::Null,
            recipient_id: number,
            recipient_label: "",
            text: &self.text,
            reply_to: self.reply.as_deref(),
            observed_at: self.time,
        }, self.media.take())
    }
}

fn kind(mime: &str) -> &'static str {
    let mime = mime.to_ascii_lowercase();
    if mime.starts_with("image/") {
        "image"
    } else if mime.starts_with("audio/") || matches!(mime.as_str(), "application/ogg" | "application/x-ogg") {
        "audio"
    } else if mime.starts_with("video/") {
        "video"
    } else if mime.starts_with("text/") || matches!(mime.as_str(), "application/pdf" | "application/json")
        || ["word","spreadsheet","excel","presentation","document","csv"].iter().any(|term| mime.contains(*term))
    {
        "document"
    } else {
        "other"
    }
}

pub(super) fn allowed(sender: &str, list: &str) -> bool {
    address(sender).as_deref() == Some(sender)
        && (list.trim().is_empty()
            || list
                .split([',', ';', '\n'])
                .any(|s| address(s).as_deref() == Some(sender)))
}

pub(super) fn parse(raw: &Value, allowed: &str) -> Option<Observation> {
    let id = identifier(&raw["id"])?;
    let sender = peer(&raw["from"], &raw["from_user_id"])?;
    if !self::allowed(&sender, allowed) {
        return None;
    }
    let ty = raw["type"].as_str()?;
    let (text, media) = match ty {
        "text" => (
            match &raw["text"]["body"] {
                Value::String(s) if !s.trim().is_empty() => s.clone(),
                value @ (Value::Number(_) | Value::Bool(_)) => value.to_string(),
                _ => return None,
            },
            None,
        ),
        "image" | "document" | "video" | "audio" => {
            let item = &raw[ty];
            let external = identifier(&item["id"])?;
            let mime = item["mime_type"].as_str().filter(|s| !s.is_empty()).unwrap_or("application/octet-stream");
            let name = item["filename"].as_str().filter(|v| !v.is_empty()).map(str::to_owned).unwrap_or_else(|| {
                let base: String = external.chars().take(12).collect();
                let suffix = match mime {
                    "image/jpeg" => ".jpg".to_owned(),
                    "application/octet-stream" => ".bin".to_owned(),
                    _ => mime_guess::get_mime_extensions_str(mime)
                        .and_then(|exts| exts.first()).map(|ext| format!(".{ext}")).unwrap_or_default(),
                };
                format!("{ty}-{base}{suffix}")
            });
            (item["caption"].as_str().unwrap_or_default().to_owned(), Some(Media {
                id: external, name, mime: mime.to_owned(), kind: kind(mime),
            }))
        }
        _ => return None,
    };
    let time = raw["timestamp"].as_i64()
        .or_else(|| raw["timestamp"].as_str()?.parse().ok())
        .filter(|timestamp| *timestamp > 0)
        .and_then(|timestamp| DateTime::from_timestamp(timestamp, 0))
        .unwrap_or_else(Utc::now);
    Some(Observation {
        id, sender, text, media, time,
        reply: identifier(&raw["context"]["id"]),
    })
}
