//! Deliver only the reply owned by an admitted conversation, using a
//! stable Matrix transaction ID and the same journal as other transports.
use super::{
    active_identity, directory,
    incoming::{account_binding, endpoint, ids},
    voice,
};
use crate::{
    app::{
        harness::contracts::InferenceError,
        messenger::{
            external_delivery::{self, Anchor, Claim, DeliveryBatch, DeliveryError, Sent},
            external_ingress::{RoomKind, Scope},
            remote::{self, Account, json_response},
        },
    },
    core::{http::AppState, params::crypto::Encryption},
};
use serde_json::json;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

type Tx<'a> = Transaction<'a, Postgres>;

pub(crate) async fn admitted_binding(
    db: &mut Tx<'_>,
    scope: Scope,
    key: &Encryption,
    room: &str,
    sender: &str,
    recipient: &str,
) -> Result<[u8; 32], InferenceError> {
    proof(db, scope, key, room, sender, recipient, None).await
}

pub(crate) async fn admitted_room_binding(
    db: &mut Tx<'_>,
    scope: Scope,
    key: &Encryption,
    room: &str,
    sender: &str,
    recipient: &str,
    direct: bool,
) -> Result<[u8; 32], InferenceError> {
    let binding = admitted_binding(db, scope, key, room, sender, recipient).await?;
    Ok(for_room(key, binding, direct))
}

// A private reply cannot be transferred into a group after admission.
fn for_room(key: &Encryption, binding: [u8; 32], direct: bool) -> [u8; 32] {
    if direct {
        binding
    } else {
        key.authenticate(b"galaris:matrix:group:v1", &binding)
    }
}

async fn proof(
    db: &mut Tx<'_>,
    scope: Scope,
    key: &Encryption,
    room: &str,
    sender: &str,
    recipient: &str,
    transport: Option<&Account>,
) -> Result<[u8; 32], InferenceError> {
    let denied = InferenceError::Forbidden;
    if scope.protocol != "matrix"
        || !room.starts_with('!')
        || !sender.starts_with('@')
        || !recipient.starts_with('@')
        || sender == recipient
    {
        return Err(denied);
    }
    let (values, base) = remote::binding(db, scope).await.ok_or(denied)?;
    let value = |name| values.value(name, Some(key)).map_err(|_| denied);
    let identity = value("user_id")?
        .filter(|s| !s.trim().is_empty())
        .ok_or(denied)?;
    if (identity.starts_with('@') && identity != recipient)
        || (value("token")?.is_none_or(|v| v.is_empty())
            && value("password")?.is_none_or(|v| v.is_empty()))
    {
        return Err(denied);
    }
    for (field, target) in [("allowed_user_ids", sender), ("allowed_room_ids", room)] {
        let allowed = ids(value(field)?);
        if !allowed.is_empty() && !allowed.contains(target) {
            return Err(denied);
        }
    }
    let account = account_binding(&base, recipient);
    if !crate::app::messenger::external_ingress::matrix::bound(db, scope, &account)
        .await
        .map_err(|_| InferenceError::Storage)?
    {
        return Err(denied);
    }
    let fingerprint = values.fingerprint(key).map_err(|_| denied)?;
    if transport.is_some_and(|client| !client.matches_binding(scope, &base, fingerprint)) {
        return Err(denied);
    }
    let mut proof = fingerprint.to_vec();
    proof.extend(account.as_bytes());
    // Keep the destination pinned when the delivery worker releases the
    // input locks to verify membership on the homeserver.
    for participant in [room, sender] {
        proof.extend((participant.len() as u64).to_be_bytes());
        proof.extend(participant.as_bytes());
    }
    Ok(key.authenticate(b"galaris:matrix:admission:v1", &proof))
}

async fn validated(
    state: &AppState,
    account: &Account,
    source: Uuid,
    expected: [u8; 32],
) -> Result<(Tx<'static>, Anchor), DeliveryError> {
    let mut db = state.pool.begin().await?;
    if state.shutdown.is_cancelled() {
        return Err(DeliveryError::Revoked);
    }
    let scope = account.scope();
    let anchor = external_delivery::resolve_anchor(&mut db, scope, source).await?;
    let key = state.encryption.as_deref().ok_or(DeliveryError::Revoked)?;
    let direct = matches!(anchor.room_kind(), RoomKind::Direct);
    if proof(
            &mut db,
            scope,
            key,
            anchor.room_id(),
            anchor.sender_id(),
            anchor.bot_id(),
            Some(account),
        )
        .await
        .map(|binding| for_room(key, binding, direct))
        != Ok(expected)
    {
        return Err(DeliveryError::Revoked);
    }
    Ok((db, anchor))
}

pub(crate) async fn reply_to_admitted(
    state: &AppState,
    scope: Scope,
    source: Uuid,
    delivery_id: Uuid,
    text: &str,
    expected: [u8; 32],
) -> Result<Vec<Uuid>, DeliveryError> {
    let parts = [text];
    let batch = DeliveryBatch::new(delivery_id, &parts)?;
    let account = Account::load(state, scope)
        .await
        .ok_or(DeliveryError::Revoked)?;
    let (db, anchor) = validated(state, &account, source, expected).await?;
    db.commit().await?;
    let url = |parts: &[&str]| endpoint(&account, parts).map_err(|_| DeliveryError::Invalid);
    let (_, token) = match active_identity(scope.connection_id, &account) {
        Some(session) => session,
        None => directory::credentials(&account)
            .await
            .ok_or(DeliveryError::Revoked)?,
    };
    let who = json_response(
        account
            .client
            .get(url(&["account", "whoami"])?)
            .bearer_auth(&token),
    )
    .await;
    if who.as_ref().and_then(|v| v["user_id"].as_str()) != Some(anchor.bot_id()) {
        return Err(DeliveryError::Revoked);
    }
    let room = anchor.room_id();
    if voice::joined_room(
        &account.client,
        url(&["rooms", room])?,
        &token,
        anchor.bot_id(),
        anchor.sender_id(),
        matches!(anchor.room_kind(), RoomKind::Direct),
    )
    .await
        != Some(true)
    {
        return Err(DeliveryError::Revoked);
    }
    let target = url(&[
        "rooms",
        room,
        "send",
        "m.room.message",
        &delivery_id.to_string(),
    ])?;
    let body = json!({"msgtype":"m.text","body":text,"m.relates_to":{"m.in_reply_to":{"event_id":anchor.remote_id()}}});
    // Verify the exact account and contact again after the network waits.
    let (mut db, _) = validated(state, &account, source, expected).await?;
    let claim = external_delivery::claim(&mut db, scope, &anchor, &batch, 0).await?;
    db.commit().await?;
    let attempt = match claim {
        Claim::Attempt(attempt) => attempt,
        Claim::Sent(id) => return Ok(vec![id]),
        Claim::NotSafeToRetry => return Err(DeliveryError::Conflict),
    };
    let result = async {
        let request = account
            .client
            .put(target)
            .bearer_auth(token)
            .json(&body);
        let response = crate::core::http::control_request(request, 20)
            .send()
            .await
            .map_err(|_| DeliveryError::Invalid)?;
        let data = remote::response_json(response)
            .await
            .ok_or(DeliveryError::Invalid)?;
        let remote_id = data["event_id"]
            .as_str()
            .filter(|v| v.starts_with('$') && v.len() > 1 && !v.chars().any(char::is_control))
            .ok_or(DeliveryError::Invalid)?;
        let (mut db, _) = validated(state, &account, source, expected).await?;
        let id = external_delivery::finish(
            &mut db,
            scope,
            &attempt,
            Sent {
                remote_id,
                observed_at: chrono::Utc::now(),
            },
        )
        .await?;
        db.commit().await?;
        Ok(vec![id])
    }
    .await;
    if result.is_err()
        && let Ok(mut db) = state.pool.begin().await
        && external_delivery::mark_unknown(&mut db, scope, &attempt)
            .await
            .is_ok()
    {
        let _ = db.commit().await;
    }
    result
}
