//! OneBot private and group events and single-use delivery receipts.
use super::*;
use crate::app::messenger::{
    external_delivery::{self, Anchor, Claim, DeliveryBatch, DeliveryError, Sent},
    external_ingress::{ObservedText, RoomKind, push},
};
use serde_json::json;
use uuid::Uuid;

const DENIED: DeliveryError = DeliveryError::Revoked;

pub(super) fn signature(account: &Binding) -> [u8; 32] {
    Sha256::digest(
        json!([
            account.scope.connection_id,
            account.scope.service_id,
            account.scope.agent_id,
            account.platform,
            account.user,
            account.fingerprint
        ])
        .to_string(),
    )
    .into()
}

pub(crate) async fn admitted_binding(
    tx: &mut Tx<'_>,
    scope: Scope,
    key: &Encryption,
    room: &str,
    sender: &str,
    bot: &str,
    direct: bool,
) -> Result<[u8; 32], DeliveryError> {
    let account = load(tx, key, scope).await.ok_or(DENIED)?;
    if scope.protocol != "one_bot"
        || account.user != bot
        || !valid_destination(room, sender, direct)
    {
        return Err(DENIED);
    }
    Ok(signature(&account))
}

fn valid_destination(room: &str, sender: &str, direct: bool) -> bool {
    if direct {
        room.strip_prefix("direct:") == Some(sender)
    } else {
        room.strip_prefix("group:").is_some_and(|id| !id.is_empty())
    }
}

pub(crate) async fn proof(
    tx: &mut Tx<'_>,
    scope: Scope,
    key: &Encryption,
    platform: &str,
    anchor: &Anchor,
) -> Result<[u8; 32], DeliveryError> {
    let account = load(tx, key, scope).await.ok_or(DENIED)?;
    if scope.protocol != "one_bot"
        || account.platform != platform
        || account.user != anchor.bot_id()
        || !matches!(anchor.room_kind(), RoomKind::Direct)
        || !valid_destination(anchor.room_id(), anchor.sender_id(), true)
    {
        return Err(DENIED);
    }
    Ok(signature(&account))
}

pub(super) fn valid_file_id(id: &str) -> bool {
    !id.trim().is_empty()
        && id.chars().count() <= 512
        && !id.contains(['/', '\\', ':'])
        && !id.chars().any(char::is_control)
        && !matches!(id, "." | "..")
}

fn media(kind: &str, data: &Value) -> Option<push::ReceivedFile> {
    let id = identifier(&data["file_id"]).or_else(|| identifier(&data["file"]))?;
    // Adapter paths and inline payloads are not stable provider identifiers.
    if !valid_file_id(&id) {
        return None;
    }
    let name = data["name"]
        .as_str()
        .or_else(|| data["file_name"].as_str())
        .filter(|s| {
            !s.trim().is_empty() && !s.contains(['/', '\\']) && !s.chars().any(char::is_control)
        })
        .unwrap_or(&id)
        .to_owned();
    let mime = data["mime_type"]
        .as_str()
        .or_else(|| data["mime"].as_str())
        .filter(|s| s.contains('/') && !s.chars().any(char::is_control))
        .unwrap_or("application/octet-stream")
        .to_owned();
    let size = data
        .get("file_size")
        .or_else(|| data.get("size"))
        .and_then(|s| s.as_i64().or_else(|| s.as_str()?.parse().ok()))
        .filter(|n| *n >= 0);
    let kind = match kind {
        "image" => "image",
        "record" => "audio",
        "video" => "video",
        "file" => "document",
        _ => return None,
    };
    Some(push::ReceivedFile {
        id,
        name,
        mime,
        size,
        url: None,
        kind,
    })
}

#[derive(Default)]
struct Content {
    text: String,
    parent: Option<String>,
    files: Vec<push::ReceivedFile>,
}

impl Content {
    fn segment(&mut self, kind: &str, data: &Value) {
        match kind {
            "reply" if self.parent.is_none() => {
                self.parent = identifier(&data["id"])
                    .filter(|id| id.chars().count() <= 512 && !id.contains('\0'));
            }
            "text" => {
                if let Some(text) = data["text"].as_str() {
                    self.text.push_str(text);
                }
            }
            "image" | "record" | "video" | "file" => {
                if let Some(file) = media(kind, data) {
                    self.files.push(file);
                }
            }
            _ => {}
        }
    }

    fn from_cq(&mut self, mut raw: &str) {
        // Split before unescaping. An escaped bracket is always literal text.
        while let Some((before, tail)) = raw.split_once("[CQ:") {
            self.text.push_str(&unescape(before));
            let end = tail.find(['[', ']']).unwrap_or(tail.len());
            if !tail[end..].starts_with(']') {
                self.text.push_str("[CQ:");
                self.text.push_str(&unescape(&tail[..end]));
                raw = &tail[end..];
                continue;
            }
            let segment = &tail[..end];
            let rest = &tail[end + 1..];
            let mut fields = segment.split(',');
            let kind = fields.next().unwrap_or_default();
            if kind.is_empty() || kind.contains(' ') {
                self.text.push_str("[CQ:");
                raw = tail;
                continue;
            }
            let mut data = serde_json::Map::new();
            for entry in fields {
                if let Some((key, value)) = entry.split_once('=') {
                    data.insert(
                        key.to_owned(),
                        Value::String(unescape(&value.replace("&#44;", ","))),
                    );
                }
            }
            self.segment(kind, &Value::Object(data));
            raw = rest;
        }
        self.text.push_str(&unescape(raw));
    }
}

fn unescape(raw: &str) -> String {
    raw.replace("&#91;", "[")
        .replace("&#93;", "]")
        .replace("&amp;", "&")
}

fn content(value: &Value) -> Option<Content> {
    let mut result = Content::default();
    if let Some(raw) = value.as_str() {
        result.from_cq(raw);
    } else {
        for part in value.as_array()? {
            if let Some(kind) = part["type"].as_str() {
                result.segment(kind, &part["data"]);
            }
        }
    }
    (!result.text.trim().is_empty() || !result.files.is_empty()).then_some(result)
}

fn timestamp(value: &Value) -> Option<chrono::DateTime<chrono::Utc>> {
    if let Some(t) = value
        .as_i64()
        .or_else(|| value.as_str()?.trim().parse().ok())
    {
        return chrono::DateTime::from_timestamp(t, 0);
    }
    value.as_str()?.parse().ok()
}

pub(super) async fn receive(state: &AppState, account: &Binding, event: Value) -> Option<()> {
    if event["post_type"] != "message"
        || identifier(&event["self_id"]).as_ref() != Some(&account.user)
    {
        return Some(());
    }
    let (
        Some(peer),
        Some(remote),
        Some(Content {
            text,
            parent,
            files,
        }),
    ) = (
        identifier(&event["user_id"]),
        identifier(&event["message_id"]),
        content(&event["message"]).or_else(|| content(&event["raw_message"])),
    ) else {
        return Some(());
    };
    if peer == account.user {
        return Some(());
    }
    let (room, kind) = match event["message_type"].as_str() {
        Some("private") => {
            (format!("direct:{peer}"), RoomKind::Direct)
        }
        Some("group") => {
            let Some(group) = identifier(&event["group_id"]) else {
                return Some(());
            };
            (format!("group:{group}"), RoomKind::Group)
        }
        _ => return Some(()),
    };
    let scope = account.scope;
    let mut tx = state.pool.begin().await.ok()?;
    transport::current(&mut tx, state.encryption.as_deref()?, account).await?;
    // The top-level user_id is authoritative. OneBot allows stale cached sender
    // details and temporary private conversations originating in a group.
    let profile = &event["sender"];
    let label = if profile["user_id"].is_null()
        || identifier(&profile["user_id"]).as_ref() == Some(&peer)
    {
        profile["nickname"].as_str().unwrap_or_default()
    } else {
        ""
    };
    let message = ObservedText {
        remote_id: &remote,
        room_id: &room,
        room_label: "",
        room_kind: kind,
        sender_id: &peer,
        sender_label: label,
        sender_profile: &Value::Null,
        recipient_id: &account.user,
        recipient_label: "",
        text: &text,
        reply_to: parent.as_deref(),
        observed_at: timestamp(&event["time"]).unwrap_or_else(chrono::Utc::now),
    };
    if !files.is_empty() {
        archive::pin(&mut tx, account).await?;
    }
    let (id, _) = match push::record_locked_files(&mut tx, scope, message, &files).await {
        Ok(id) => id,
        Err(external_ingress::IngressError::Invalid) => return Some(()),
        Err(_) => return None,
    };
    if !text.trim().is_empty() {
        use crate::app::conversation::external_text_admission::{Admission, admit_observed_text};
        let outcome = admit_observed_text(&mut tx, scope, id).await.ok()?;
        if matches!(kind, RoomKind::Group) && matches!(outcome, Admission::Unavailable) {
            // Another member may already own the room's frozen round.
            push::defer_group_reply(&mut tx, scope, id).await.ok()?;
        }
    }
    tx.commit().await.ok()
}

pub(crate) async fn reply_to_admitted(
    state: &AppState,
    scope: Scope,
    source: Uuid,
    delivery: Uuid,
    text: &str,
    expected: [u8; 32],
) -> Result<Vec<Uuid>, DeliveryError> {
    send(state, scope, source, delivery, text, expected, false).await
}

pub(crate) async fn reply(
    state: &AppState,
    scope: Scope,
    source: Uuid,
    delivery: Uuid,
    text: &str,
    expected: [u8; 32],
) -> Result<Vec<Uuid>, DeliveryError> {
    send(state, scope, source, delivery, text, expected, true).await
}

async fn send(
    state: &AppState,
    scope: Scope,
    source: Uuid,
    delivery: Uuid,
    text: &str,
    expected: [u8; 32],
    referrer: bool,
) -> Result<Vec<Uuid>, DeliveryError> {
    let key = state.encryption.as_deref().ok_or(DENIED)?;
    let account = binding(state, scope).await.ok_or(DENIED)?;
    if signature(&account) != expected {
        return Err(DENIED);
    }
    let socket = Transport::open(state, &account).await.ok_or(DENIED)?;
    let login = socket.call("get_login_info", None).await.ok_or(DENIED)?;
    if identifier(&login["user_id"]).as_ref() != Some(&account.user) {
        return Err(DENIED);
    }
    let mut tx = state.pool.begin().await?;
    let anchor = if referrer {
        external_delivery::resolve_referrer(&mut tx, scope, source).await?
    } else {
        external_delivery::resolve_anchor(&mut tx, scope, source).await?
    };
    if admitted_binding(
        &mut tx,
        scope,
        key,
        anchor.room_id(),
        anchor.sender_id(),
        anchor.bot_id(),
        matches!(anchor.room_kind(), RoomKind::Direct),
    )
    .await?
        != expected
    {
        return Err(DENIED);
    }
    let group = match anchor.room_kind() {
        RoomKind::Group if !referrer => {
            Some(anchor.room_id().strip_prefix("group:").ok_or(DENIED)?)
        }
        RoomKind::Group => return Err(DENIED),
        RoomKind::Direct => None,
    };
    if let Some(group) = group {
        tx.commit().await?;
        let members = socket
            .call("get_group_member_list", Some(group))
            .await
            .ok_or(DENIED)?;
        let members = members.as_array().ok_or(DENIED)?;
        for user in [anchor.bot_id(), anchor.sender_id()] {
            if !members
                .iter()
                .any(|m| identifier(&m["user_id"]).as_deref() == Some(user))
            {
                // A confirmed absence ends this round before any send attempt.
                return Ok(Vec::new());
            }
        }
        tx = state.pool.begin().await?;
        if signature(&load(&mut tx, key, scope).await.ok_or(DENIED)?) != expected {
            return Err(DENIED);
        }
    }
    let parts = [text];
    let batch = DeliveryBatch::new(delivery, &parts)?;
    let attempt = match external_delivery::claim(&mut tx, scope, &anchor, &batch, 0).await? {
        Claim::Sent(id) => return Ok(vec![id]),
        Claim::NotSafeToRetry => return Err(DeliveryError::Conflict),
        Claim::Attempt(value) => value,
    };
    tx.commit().await?;
    let (action, mut params) = match group {
        Some(id) => ("send_group_msg", json!({"group_id":id})),
        None => ("send_private_msg", json!({"user_id":anchor.sender_id()})),
    };
    params["message"] = json!([
        {"type":"reply","data":{"id":anchor.remote_id()}},
        {"type":"text","data":{"text":text}}
    ]);
    let result = socket.request(action, params).await;
    let mut tx = state.pool.begin().await?;
    let Some(remote) = result.and_then(|data| identifier(&data["message_id"])) else {
        external_delivery::mark_unknown(&mut tx, scope, &attempt).await?;
        tx.commit().await?;
        return Err(DeliveryError::Conflict);
    };
    if admitted_binding(
        &mut tx,
        scope,
        key,
        anchor.room_id(),
        anchor.sender_id(),
        anchor.bot_id(),
        matches!(anchor.room_kind(), RoomKind::Direct),
    )
    .await?
        != expected
    {
        return Err(DENIED);
    }
    let id = external_delivery::finish(
        &mut tx,
        scope,
        &attempt,
        Sent {
            remote_id: &remote,
            observed_at: chrono::Utc::now(),
        },
    )
    .await?;
    tx.commit().await?;
    Ok(vec![id])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cq_and_structured_parts_preserve_captions_and_all_usable_files() {
        let parsed = content(&json!(
            "A &#91;CQ:face&#93; &amp; [CQ:reply,id=42][CQ:reply,id=17][CQ:image,file=one&#44;two.png][CQ:other,key=secret]B"
        )).unwrap();
        assert_eq!(parsed.text, "A [CQ:face] & B");
        assert_eq!(parsed.parent.as_deref(), Some("42"));
        assert_eq!(parsed.files[0].id, "one,two.png");
        let body = "a".repeat(100_001);
        let mut parts = vec![
            json!({"type":"text","data":{"text":body}}),
            json!({"type":"image","data":{"file":"file:///not-an-id"}}),
            json!({"type":"unsupported"}),
            Value::Null,
        ];
        parts.extend((0..21).map(|id| json!({"type":"file","data":{"file_id":id}})));
        let parsed = content(&Value::Array(parts)).unwrap();
        assert_eq!(parsed.text, body);
        assert_eq!(parsed.files.len(), 21);
        assert_eq!(
            timestamp(&json!("1700000000")),
            timestamp(&json!(1700000000))
        );
    }
}
