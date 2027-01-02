use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde_json::Value;

use super::external_ingress::{ObservedText, RoomKind, push::Media};

pub(in crate::bridge::whatsapp) use crate::bridge::whatsapp::identity::{identifier, scoped_id};
use crate::bridge::whatsapp::identity::{address, peer};
pub(super) use crate::bridge::whatsapp::identity::contacts;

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
