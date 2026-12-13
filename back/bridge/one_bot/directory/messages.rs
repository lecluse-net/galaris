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
        .chars()
        .take(512)
        .collect();
    let mime = data["mime_type"]
        .as_str()
        .or_else(|| data["mime"].as_str())
        .filter(|s| s.contains('/') && !s.chars().any(char::is_control))
        .unwrap_or("application/octet-stream")
        .chars()
        .take(255)
        .collect();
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

fn content(value: &Value) -> Option<(String, Option<String>, Vec<push::ReceivedFile>)> {
    let mut files = Vec::new();
    let mut text = String::new();
    let mut parent = None;
    if let Some(raw) = value.as_str() {
        if raw.contains("[CQ:") {
            return None;
        }
        text.push_str(raw);
    } else {
        for part in value.as_array()? {
            match part["type"].as_str()? {
                "reply" if parent.is_none() => parent = Some(identifier(&part["data"]["id"])?),
                "text" => text.push_str(part["data"]["text"].as_str()?),
                "at" | "face" => {}
                kind @ ("image" | "record" | "video" | "file") if files.len() < 20 => {
                    files.push(media(kind, &part["data"])?)
                }
                _ => return None,
            }
        }
    }
    ((!text.trim().is_empty() || !files.is_empty()) && text.chars().count() <= 100000)
        .then_some((text, parent, files))
}

pub(super) async fn receive(state: &AppState, account: &Binding, event: Value) -> Option<()> {
    if event["post_type"] != "message"
        || identifier(&event["self_id"]).as_ref() != Some(&account.user)
    {
        return Some(());
    }
    let (Some(peer), Some(remote), Some((text, parent, files)), Some(at)) = (
        identifier(&event["user_id"]),
        identifier(&event["message_id"]),
        content(&event["message"]),
        event["time"]
            .as_i64()
            .and_then(|t| chrono::DateTime::from_timestamp(t, 0)),
    ) else {
        return Some(());
    };
    if peer == account.user
        || (!event["sender"]["user_id"].is_null()
            && identifier(&event["sender"]["user_id"]).as_ref() != Some(&peer))
    {
        return Some(());
    }
    let (room, kind) = match event["message_type"].as_str() {
        Some("private") if event["group_id"].is_null() && event["sub_type"] != "group" => {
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
    let message = ObservedText {
        remote_id: &remote,
        room_id: &room,
        room_label: "",
        room_kind: kind,
        sender_id: &peer,
        sender_label: event["sender"]["nickname"].as_str().unwrap_or_default(),
        sender_profile: &Value::Null,
        recipient_id: &account.user,
        recipient_label: "",
        text: &text,
        reply_to: parent.as_deref(),
        observed_at: at,
    };
    if !files.is_empty() {
        archive::pin(&mut tx, account).await?;
    }
    let id = match push::record_files(&mut tx, scope, message, &files).await {
        Ok(id) => id,
        Err(external_ingress::IngressError::Invalid) => return Some(()),
        Err(_) => return None,
    };
    if files.is_empty() && !push::has_media(&mut tx, scope, id).await.ok()? {
        use crate::app::conversation::external_text_admission::{Admission, admit_observed_text};
        let outcome = admit_observed_text(&mut tx, scope, id).await.ok()?;
        if matches!(kind, RoomKind::Group) && matches!(outcome, Admission::Unavailable) {
            // Another member may already own the room's frozen round.
            sqlx::query("UPDATE messenger_messages SET metadata=metadata||jsonb_build_object('one_bot_deferred',true)
                WHERE id=$1 AND status='received'").bind(id).execute(&mut *tx).await.ok()?;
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
