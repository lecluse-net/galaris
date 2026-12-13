use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde_json::Value;

use super::external_ingress::{ObservedText, RoomKind, push::Media};

fn phone(raw: &str) -> String {
    raw.chars().filter(char::is_ascii_digit).collect()
}

pub(super) fn contacts(value: &Value) -> BTreeMap<String, &str> {
    value["contacts"].as_array().into_iter().flatten().filter_map(|item| {
        Some((phone(item["wa_id"].as_str()?), item["profile"]["name"].as_str()?))
    }).collect()
}

pub(super) struct Observation<'a> {
    sender: String,
    id: &'a str,
    text: &'a str,
    reply: Option<&'a str>,
    time: DateTime<Utc>,
    media: Option<Media>,
}

impl Observation<'_> {
    pub(super) fn observed<'a>(
        &'a mut self,
        number: &'a str,
        contacts: &'a BTreeMap<String, &str>,
    ) -> (ObservedText<'a>, Option<Media>) {
        (ObservedText {
            remote_id: self.id,
            room_id: &self.sender,
            room_label: "",
            room_kind: RoomKind::Direct,
            sender_id: &self.sender,
            sender_label: contacts.get(&self.sender).copied().unwrap_or_default(),
            sender_profile: &Value::Null,
            recipient_id: number,
            recipient_label: "",
            text: self.text,
            reply_to: self.reply,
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
    !sender.is_empty() && sender.bytes().all(|b| b.is_ascii_digit())
        && (list.trim().is_empty() || list.split([',', ';', '\n']).any(|s| phone(s) == sender))
}

pub(super) fn parse<'a>(raw: &'a Value, allowed: &str) -> Option<Observation<'a>> {
    let id = raw["id"].as_str().filter(|v| !v.is_empty())?;
    let sender = phone(raw["from"].as_str()?);
    if !self::allowed(&sender, allowed) {
        return None;
    }
    let ty = raw["type"].as_str()?;
    let (text, media) = match ty {
        "text" => (raw["text"]["body"].as_str().filter(|v| !v.trim().is_empty())?, None),
        "image" | "document" | "video" | "audio" => {
            let item = &raw[ty];
            let external = item["id"].as_str().filter(|v| !v.is_empty())?;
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
            (item["caption"].as_str().unwrap_or_default(), Some(Media {
                id: external.to_owned(), name, mime: mime.to_owned(), kind: kind(mime),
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
        reply: raw["context"]["id"].as_str().filter(|v| !v.is_empty()),
    })
}
