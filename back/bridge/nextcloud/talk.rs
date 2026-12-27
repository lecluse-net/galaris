//! Talk transport shared by the live inbox and private Goal questions.
//! Each reader maintains its own cursor, independent of passive history.
use super::history;
mod inbox;
use crate::{
    app::messenger::{
        external_delivery::{self, Anchor, Claim, DeliveryBatch, DeliveryError, Sent},
        external_ingress::{RoomKind, Scope},
        remote::{self, Account},
    },
    core::{http::AppState, params::crypto::Encryption},
};
pub(crate) use inbox::{archive_matches, serve};
use reqwest::{Method, RequestBuilder};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

type Tx<'a> = Transaction<'a, Postgres>;
const DENIED: DeliveryError = DeliveryError::Revoked;

pub(crate) async fn binding(
    tx: &mut Tx<'_>,
    scope: Scope,
    key: &Encryption,
    base: &str,
    anchor: &Anchor,
) -> Result<[u8; 32], DeliveryError> {
    proof(tx, scope, key, Some(base), anchor, None).await
}

pub(crate) async fn admitted_binding(
    tx: &mut Tx<'_>,
    scope: Scope,
    key: &Encryption,
    source: Uuid,
) -> Result<[u8; 32], DeliveryError> {
    let anchor = external_delivery::resolve_anchor(tx, scope, source).await?;
    proof(tx, scope, key, None, &anchor, None).await
}

async fn proof(
    tx: &mut Tx<'_>,
    scope: Scope,
    key: &Encryption,
    base: Option<&str>,
    anchor: &Anchor,
    transport: Option<&Account>,
) -> Result<[u8; 32], DeliveryError> {
    let (values, current) = remote::binding(tx, scope).await.ok_or(DENIED)?;
    if scope.protocol != "nextcloud_talk"
        || base.is_some_and(|url| url != current)
        || values
            .value("login", Some(key))
            .map_err(|_| DENIED)?
            .as_deref()
            != Some(anchor.bot_id())
        || !valid_token(anchor.room_id())
    {
        return Err(DENIED);
    }
    if base.is_none() && !inbox::bound(tx, scope, &current, anchor.bot_id()).await? {
        return Err(DENIED);
    }
    let fingerprint = values.fingerprint(key).map_err(|_| DENIED)?;
    if transport.is_some_and(|client| !client.matches_binding(scope, &current, fingerprint)) {
        return Err(DENIED);
    }
    let mut proof = json!([
            current,
            fingerprint,
            anchor.room_id(),
            anchor.sender_id(),
            anchor.remote_id()
        ]);
    if matches!(anchor.room_kind(), RoomKind::Group) {
        if base.is_some() {
            return Err(DENIED);
        }
        proof.as_array_mut().ok_or(DENIED)?.push(json!("group"));
    }
    Ok(Sha256::digest(proof.to_string()).into())
}

fn request(account: &Account, method: Method, path: &str) -> Option<RequestBuilder> {
    Some(
        account
            .client
            .request(
                method,
                format!("{}/ocs/v2.php/apps/spreed/api/{path}", account.base),
            )
            .basic_auth(account.value("login")?, Some(account.value("password")?))
            .header("OCS-APIRequest", "true")
            .header("Accept", "application/json"),
    )
}

async fn data(request: RequestBuilder) -> Option<Value> {
    let mut body = remote::json_response(request).await?;
    let ocs = &mut body["ocs"];
    if ocs["meta"]["status"] == "failure"
        || ocs["meta"]["statuscode"].as_u64().is_some_and(|s| s >= 400)
    {
        return None;
    }
    ocs.get_mut("data").map(Value::take)
}

pub(crate) fn valid_token(token: &str) -> bool {
    !matches!(token, "" | "." | "..")
        && !token.trim().is_empty()
        && !token.contains(['/', '\\'])
        && token.chars().count() <= 512
        && !token.chars().any(char::is_control)
}

pub(crate) fn segment(token: &str) -> String {
    url::form_urlencoded::byte_serialize(token.as_bytes())
        .collect::<String>()
        .replace('+', "%20")
}

fn group(room: &Value) -> Option<bool> {
    match number(&room["type"])? {
        1 => Some(false),
        2 | 3 => Some(true),
        _ => None,
    }
}

fn joined(members: &Value, bot: &str, group: bool) -> Option<std::collections::HashSet<String>> {
    let mut ids = std::collections::HashSet::new();
    for member in members.as_array()? {
        if !member["actorType"].is_null() && member["actorType"] != "users" {
            if group {
                continue;
            }
            return None;
        }
        let id = member["actorId"]
            .as_str()
            .or_else(|| member["userId"].as_str())?;
        if !id.is_empty() {
            ids.insert(id.to_owned());
        }
    }
    if !ids.remove(bot) || (!group && ids.len() != 1) {
        return None;
    }
    Some(ids)
}

async fn participants(
    account: &Account,
    token: &str,
    bot: &str,
    expected_group: bool,
) -> Option<std::collections::HashSet<String>> {
    let path = format!("v4/room/{}", segment(token));
    let room = data(request(account, Method::GET, &path)?).await?;
    if group(&room)? != expected_group
        || room["token"] != token
        || room["isArchived"] == true
        || room["actorId"].as_str().is_some_and(|id| id != bot)
    {
        return None;
    }
    let members = data(request(
        account,
        Method::GET,
        &format!("{path}/participants"),
    )?)
    .await?;
    joined(&members, bot, expected_group)
}

#[test]
fn talk_keeps_the_authorized_audience_and_encodes_the_whole_token() {
    let members = json!([{"actorId":"local"},{"actorId":"peer"},{"actorId":"other"}]);
    assert!(joined(&members, "local", false).is_none());
    assert!(joined(&members, "local", true).unwrap().contains("other"));
    assert!(joined(&members, "absent", true).is_none());
    assert!(valid_token(&"é".repeat(512)));
    assert_eq!(segment("a:b #x"), "a%3Ab%20%23x");
    assert!(!valid_token("../other"));
}

async fn checked(
    tx: &mut Tx<'_>,
    state: &AppState,
    account: &Account,
    source: Uuid,
    expected: [u8; 32],
    referrer: bool,
) -> Result<Anchor, DeliveryError> {
    let scope = account.scope();
    let anchor = if referrer {
        external_delivery::resolve_referrer(tx, scope, source).await?
    } else {
        external_delivery::resolve_anchor(tx, scope, source).await?
    };
    if proof(
        tx,
        scope,
        state.encryption.as_deref().ok_or(DENIED)?,
        referrer.then_some(account.base.as_str()),
        &anchor,
        Some(account),
    )
    .await?
        != expected
    {
        return Err(DENIED);
    }
    Ok(anchor)
}

async fn open(
    state: &AppState,
    scope: Scope,
    source: Uuid,
    expected: [u8; 32],
    referrer: bool,
) -> Result<(Account, Anchor), DeliveryError> {
    let account = Account::load(state, scope).await.ok_or(DENIED)?;
    let mut tx = state.pool.begin().await?;
    let anchor = checked(&mut tx, state, &account, source, expected, referrer).await?;
    tx.commit().await?;
    let group = matches!(anchor.room_kind(), RoomKind::Group);
    if (group && referrer)
        || !participants(&account, anchor.room_id(), anchor.bot_id(), group)
            .await
            .is_some_and(|members| members.contains(anchor.sender_id()))
    {
        return Err(DENIED);
    }
    Ok((account, anchor))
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
    let (account, anchor) = open(state, scope, source, expected, referrer).await?;
    let parent = anchor.remote_id().parse::<u64>().map_err(|_| DENIED)?;
    let send = request(
        &account,
        Method::POST,
        &format!("v1/chat/{}", segment(anchor.room_id())),
    )
    .ok_or(DENIED)?
    .json(&json!({"message":text,"replyTo":parent}));
    let parts = [text];
    let batch = DeliveryBatch::new(delivery, &parts)?;
    let mut tx = state.pool.begin().await?;
    let current = checked(&mut tx, state, &account, source, expected, referrer).await?;
    let attempt = match external_delivery::claim(&mut tx, scope, &current, &batch, 0).await? {
        Claim::Sent(id) => return Ok(vec![id]),
        Claim::NotSafeToRetry => return Err(DeliveryError::Conflict),
        Claim::Attempt(a) => a,
    };
    tx.commit().await?;
    let receipt = tokio::select! {
        biased;
        _=state.shutdown.cancelled()=>None,
        result=data(send)=>result,
    };
    let mut tx = state.pool.begin().await?;
    let Some(remote) = receipt
        .filter(|v| {
            v["actorId"] == anchor.bot_id()
                && v["token"].as_str().is_none_or(|t| t == anchor.room_id())
        })
        .and_then(|v| number(&v["id"]))
        .filter(|&id| id != 0 && id != parent)
    else {
        external_delivery::mark_unknown(&mut tx, scope, &attempt).await?;
        tx.commit().await?;
        return Err(DeliveryError::Conflict);
    };
    checked(&mut tx, state, &account, source, expected, referrer).await?;
    let id = external_delivery::finish(
        &mut tx,
        scope,
        &attempt,
        Sent {
            remote_id: &remote.to_string(),
            observed_at: chrono::Utc::now(),
        },
    )
    .await?;
    tx.commit().await?;
    Ok(vec![id])
}

fn number(value: &Value) -> Option<u64> {
    value.as_u64().or_else(|| value.as_str()?.parse().ok())
}

pub(crate) struct Reply {
    pub remote: String,
    pub parent: String,
    pub text: String,
    pub label: String,
    pub observed: chrono::DateTime<chrono::Utc>,
}

pub(crate) async fn replies(
    state: &AppState,
    scope: Scope,
    source: Uuid,
    expected: [u8; 32],
    after: u64,
) -> Result<(u64, Vec<Reply>), DeliveryError> {
    let (account, anchor) = open(state, scope, source, expected, true).await?;
    let rows = page(&account, anchor.room_id(), Some(after)).await?;
    let mut cursor = after;
    let mut replies = Vec::new();
    for row in &rows {
        let id = number(&row["id"]).ok_or(DENIED)?;
        cursor = cursor.max(id);
        if id <= after || row["actorType"] != "users" || row["actorId"] != anchor.sender_id() {
            continue;
        }
        let Some(parent) = number(&row["parent"]["id"]).filter(|&p| p != 0 && p != id) else {
            continue;
        };
        let Some(message) = history::message(row).filter(|m| !m.text.trim().is_empty()) else {
            continue;
        };
        let Some(observed) = chrono::DateTime::from_timestamp(message.timestamp, 0) else {
            continue;
        };
        replies.push(Reply {
            remote: id.to_string(),
            parent: parent.to_string(),
            text: message.text,
            label: message.label,
            observed,
        });
    }
    Ok((cursor, replies))
}

async fn page(
    account: &Account,
    token: &str,
    after: Option<u64>,
) -> Result<Vec<Value>, DeliveryError> {
    let mut url = request(account, Method::GET, &format!("v1/chat/{}", segment(token)))
        .ok_or(DENIED)?
        .build()
        .map_err(|_| DENIED)?;
    url.url_mut()
        .query_pairs_mut()
        .append_pair("lookIntoFuture", if after.is_some() { "1" } else { "0" })
        .append_pair("timeout", "0")
        .append_pair("setReadMarker", "0")
        .append_pair("limit", "200");
    if let Some(after) = after {
        url.url_mut()
            .query_pairs_mut()
            .append_pair("lastKnownMessageId", &after.to_string());
    }
    *url.timeout_mut() = crate::core::settings::remote_control_timeout(20);
    let response = account.client.execute(url).await.map_err(|_| DENIED)?;
    if matches!(response.status().as_u16(), 204 | 304) {
        return Ok(vec![]);
    }
    let body = remote::response_json(response).await.ok_or(DENIED)?;
    let rows = body["ocs"]["data"]
        .as_array()
        .ok_or(DENIED)?;
    if body["ocs"]["meta"]["status"] == "failure" {
        return Err(DENIED);
    }
    if rows
        .iter()
        .any(|r| number(&r["id"]).is_none() || r["token"].as_str().is_some_and(|s| s != token))
    {
        return Err(DENIED);
    }
    let mut rows = rows.clone();
    rows.sort_by_key(|r| number(&r["id"]));
    Ok(rows)
}
