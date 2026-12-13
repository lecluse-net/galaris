use super::*;
use crate::app::messenger::external_ingress::{ObservedText, RoomKind, push::Media};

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
        .any(|term| m.contains(term))
    {
        "document"
    } else {
        "other"
    }
}

fn reply_body(body: &str) -> &str {
    let mut remaining = body;
    while let Some(line) = remaining.strip_prefix("> ") {
        let Some((_, tail)) = line.split_once('\n') else {
            return body;
        };
        if let Some((blank, rest)) = tail.split_once('\n')
            && blank.trim().is_empty()
        {
            return rest.trim();
        }
        remaining = tail;
    }
    body
}

pub(super) fn observe<'a>(
    policy: &Policy,
    me: &'a str,
    room: &'a str,
    raw: &'a Value,
) -> Option<(ObservedText<'a>, Option<Media>, Option<i64>)> {
    let sender = raw["sender"].as_str().filter(|v| key(v))?;
    let event = raw["event_id"].as_str().filter(|v| key(v))?;
    if raw["type"] != "m.room.message" || sender == me || !policy.allowed(room, sender) {
        return None;
    }
    let content = &raw["content"];
    let relation = &content["m.relates_to"];
    if relation["rel_type"] == "m.replace" {
        return None;
    }
    let body = content["body"].as_str().unwrap_or_default();
    let direct = policy.direct.contains(room);
    if policy.mention
        && !direct
        && !content["m.mentions"]["user_ids"]
            .as_array()
            .is_some_and(|ids| ids.iter().any(|id| id == me))
        && !caseless::default_case_fold_str(body).contains(&caseless::default_case_fold_str(me))
    {
        return None;
    }
    let default = match content["msgtype"].as_str().unwrap_or_default() {
        "" | "m.text" | "m.emote" => None,
        "m.image" => Some("image/jpeg"),
        "m.video" => Some("video/mp4"),
        "m.file" => Some("application/octet-stream"),
        "m.audio" => Some("audio/ogg"),
        _ => return None,
    };
    let mut text = reply_body(body);
    let mut size = None;
    let media = if let Some(default) = default {
        if !content["file"].is_null() {
            return None;
        }
        let id = content["url"].as_str().filter(|id| key(id))?;
        directory::locator(id)?;
        let info = &content["info"];
        let mime = info["mimetype"]
            .as_str()
            .filter(|v| !v.is_empty() && !v.contains('\0'))
            .unwrap_or(default);
        let filename = content["filename"].as_str().filter(|s| !s.is_empty());
        if filename.is_none_or(|name| name == body) {
            text = "";
        }
        let name = filename
            .unwrap_or(body)
            .rsplit(['/', '\\'])
            .next()?
            .replace('\0', "");
        let fallback = format!("matrix-{}", event.trim_start_matches('$'));
        let name = if name.trim().is_empty() {
            &fallback
        } else {
            name.trim()
        };
        size = info["size"]
            .as_i64()
            .or_else(|| info["size"].as_str()?.parse().ok())
            .filter(|n| *n >= 0);
        Some(Media {
            id: id.to_owned(),
            name: name.chars().take(255).collect(),
            mime: mime.to_owned(),
            kind: kind(mime),
        })
    } else {
        None
    };
    if (media.is_none() && text.trim().is_empty())
        || text.contains('\0')
        || text.chars().count() > 100_000
    {
        return None;
    }
    let observed_at = chrono::DateTime::from_timestamp(
        raw["origin_server_ts"]
            .as_i64()
            .unwrap_or_default()
            .div_euclid(1000),
        0,
    )?;
    Some((
        ObservedText {
            remote_id: event,
            room_id: room,
            room_label: room,
            room_kind: if direct {
                RoomKind::Direct
            } else {
                RoomKind::Group
            },
            sender_id: sender,
            sender_label: sender,
            sender_profile: &Value::Null,
            recipient_id: me,
            recipient_label: me,
            text,
            reply_to: relation["m.in_reply_to"]["event_id"]
                .as_str()
                .filter(|v| key(v)),
            observed_at,
        },
        media,
        size,
    ))
}
