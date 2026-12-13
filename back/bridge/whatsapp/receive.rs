//! WhatsApp Cloud signs the raw request, including whitespace and unknown fields.
use axum::{
    Json, body::Body,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
};
use futures_util::StreamExt;
use hmac::{Hmac, Mac};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use sha2::Sha256;
use sqlx::{Postgres, Transaction};

use super::verification::{credential, reject};
use crate::{
    app::{
        connection::{messenger_account::{matches_protocol, messenger_values_in}, parameters},
        conversation::external_text_admission::{Admission, admit_observed_text},
        messenger::external_ingress::{self, Scope, push},
    },
    core::{http::{ApiError, AppState}, params::{self, crypto::Encryption}},
};

mod message;
type Tx<'a> = Transaction<'a, Postgres>;

#[derive(Deserialize, Default)]
#[serde(default)]
struct Envelope {
    object: String,
    entry: Vec<Entry>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Entry {
    #[serde(rename = "id")]
    _id: String,
    changes: Vec<Change>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Change {
    field: String,
    value: Map<String, Value>,
}

pub(super) async fn global(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<Value>, ApiError> {
    receive(state, None, headers, body).await
}

pub(super) async fn service(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<Value>, ApiError> {
    receive(state, Some(id), headers, body).await
}

async fn bounded(headers: &HeaderMap, body: Body, limit: usize) -> Result<Vec<u8>, ApiError> {
    let bad = || reject(StatusCode::BAD_REQUEST);
    if let Some(length) = headers.get("content-length") {
        let size = length.to_str().ok().and_then(|v| v.parse::<usize>().ok()).ok_or_else(bad)?;
        if size > limit {
            return Err(reject(StatusCode::PAYLOAD_TOO_LARGE));
        }
    }
    let mut data = Vec::new();
    let mut stream = body.into_data_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|_| bad())?;
        if chunk.len() > limit - data.len() {
            return Err(reject(StatusCode::PAYLOAD_TOO_LARGE));
        }
        data.extend_from_slice(&chunk);
    }
    Ok(data)
}

fn signed(secret: &str, headers: &HeaderMap, raw: &[u8]) -> Result<Envelope, ApiError> {
    let denied = || reject(StatusCode::UNAUTHORIZED);
    let digest = headers.get("x-hub-signature-256")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("sha256="))
        .filter(|v| v.len() == 64 && !secret.is_empty())
        .and_then(|v| hex::decode(v).ok())
        .ok_or_else(denied)?;
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).map_err(|_| denied())?;
    mac.update(raw);
    mac.verify_slice(&digest).map_err(|_| denied())?;
    serde_json::from_slice(raw).map_err(|_| reject(StatusCode::BAD_REQUEST))
}

async fn receive(
    state: AppState,
    service: Option<i64>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<Value>, ApiError> {
    const LIMIT: &str = "MESSENGER_WHATSAPP_WEBHOOK_MAX_BYTES";
    const CHANNELS: &str = "MESSENGER_ENABLED_CHANNELS";
    let settings = params::stored_values_in(&state.pool, &[LIMIT, CHANNELS]).await?;
    let setting = |name| params::normalized_runtime_value(name, settings.get(name).and_then(Option::as_deref));
    if !setting(CHANNELS)
        .and_then(|v| serde_json::from_str::<Vec<String>>(&v).ok())
        .is_some_and(|channels| channels.iter().any(|v| v == "whatsapp"))
    {
        return Err(reject(StatusCode::NOT_FOUND));
    }
    let limit = setting(LIMIT).and_then(|v| v.parse().ok()).ok_or_else(ApiError::internal)?;
    let raw = bounded(&headers, body, limit).await?;
    let key = state.encryption.as_deref().ok_or_else(ApiError::internal)?;
    let mut db = state.pool.begin().await?;
    // Keep credentials and effective account settings consistent across one batch.
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ").execute(&mut *db).await?;
    let secret = credential(&mut *db, Some(key), service, true).await?;
    let payload = signed(&secret, &headers, &raw)?;
    if payload.object != "whatsapp_business_account" {
        return Ok(Json(json!({"status":"ignored"})));
    }
    let mut changes = std::collections::BTreeMap::<String, Vec<Value>>::new();
    for change in payload.entry.into_iter().flat_map(|entry| entry.changes) {
        if change.field != "messages" {
            continue;
        }
        let value = Value::Object(change.value);
        if let Some(phone) = value["metadata"]["phone_number_id"].as_str().filter(|s| !s.is_empty()) {
            changes.entry(phone.to_owned()).or_default().push(value);
        }
    }
    if !changes.is_empty() {
        for account in accounts(&mut db, key, service, &changes).await? {
            for value in &changes[&account.number] {
                process(&mut db, &account, value).await?;
            }
        }
    }
    db.commit().await?;
    Ok(Json(json!({"status":"ok"})))
}

struct Account {
    scope: Scope,
    number: String,
    allowed: String,
}

#[derive(sqlx::FromRow)]
struct Candidate {
    connection_id: i32,
    service_id: i32,
    agent_id: i32,
    kind: String,
    number: Option<String>,
    global_number: Option<sqlx::types::Json<parameters::GlobalParam>>,
    allowed: Option<String>,
    global_allowed: Option<sqlx::types::Json<parameters::GlobalParam>>,
}

async fn accounts(
    db: &mut Tx<'_>,
    key: &Encryption,
    service: Option<i64>,
    changes: &std::collections::BTreeMap<String, Vec<Value>>,
) -> Result<Vec<Account>, ApiError> {
    let rows: Vec<Candidate> = sqlx::query_as(
        "SELECT c.id AS connection_id,c.service_id,c.agent_id,s.messenger_config->>'service' AS kind,
                phone.param_value AS number,
                NULLIF(s.global_params->(s.messenger_config #>> '{param_map,phone_number_id}'),'null') AS global_number,
                allowed.param_value AS allowed,
                NULLIF(s.global_params->'allowed_phone_numbers','null') AS global_allowed
         FROM public.connections c JOIN public.services s ON s.id=c.service_id
         LEFT JOIN public.connection_params phone ON phone.connection_id=c.id
           AND phone.param_name=s.messenger_config #>> '{param_map,phone_number_id}'
         LEFT JOIN public.connection_params allowed ON allowed.connection_id=c.id
           AND allowed.param_name='allowed_phone_numbers'
         WHERE c.active AND ($1::bigint IS NULL OR c.service_id=$1)
           AND coalesce(s.messenger_config #>> '{param_map,phone_number_id}', '') <> ''
           AND s.messenger_config->>'service' IS NOT NULL ORDER BY c.id",
    )
    .bind(service)
    .fetch_all(&mut **db)
    .await?;
    let mut matched = std::collections::BTreeMap::new();
    for candidate in rows {
        if !matches_protocol(&candidate.kind, "whatsapp") {
            continue;
        }
        let Some(number) = parameters::effective(
            candidate.number.as_deref(), candidate.global_number.as_deref(),
        ).filter(|number| changes.contains_key(*number)) else { continue };
        let allowed = parameters::effective(
            candidate.allowed.as_deref(), candidate.global_allowed.as_deref(),
        ).unwrap_or_default().to_owned();
        let Candidate { connection_id, service_id, agent_id, .. } = candidate;
        let scope = Scope { connection_id, service_id, agent_id, protocol: "whatsapp" };
        matched.entry(number.to_owned()).and_modify(|account| *account = None)
            .or_insert(Some(Account { scope, number: number.to_owned(), allowed }));
    }
    let mut unique: Vec<_> = matched.into_values().flatten().collect();
    unique.sort_by_key(|account| account.scope.connection_id);
    for account in &unique {
        let scope = account.scope;
        external_ingress::lock_scope(db, scope).await.map_err(|_| ApiError::internal())?;
        let params = messenger_values_in(db, scope.connection_id, scope.service_id, scope.agent_id,
            "whatsapp", &["phone_number_id","access_token"]).await?.ok_or_else(ApiError::internal)?;
        let get = |field| params.value(field, Some(key)).map_err(|_| ApiError::internal());
        if get("phone_number_id")?.as_deref() != Some(account.number.as_str())
            || get("access_token")?.is_none_or(|value| value.is_empty())
        {
            return Err(ApiError::internal());
        }
    }
    Ok(unique)
}

pub(super) async fn allows(
    db: &mut Tx<'_>,
    key: &Encryption,
    scope: Scope,
    number: &str,
    peer: &str,
) -> Result<bool, ApiError> {
    let changes = std::collections::BTreeMap::from([(number.to_owned(), Vec::new())]);
    let matched = accounts(db, key, Some(i64::from(scope.service_id)), &changes).await?;
    Ok(matched.iter().any(|account| account.scope.connection_id == scope.connection_id
        && account.scope.agent_id == scope.agent_id && message::allowed(peer, &account.allowed)))
}

async fn process(db: &mut Tx<'_>, account: &Account, value: &Value) -> Result<(), ApiError> {
    let scope = account.scope;
    for status in value["statuses"].as_array().into_iter().flatten() {
        let Some(id) = status["id"].as_str() else { continue };
        let next = status["status"].as_str().filter(|s| !s.is_empty()).unwrap_or("unknown");
        let reason = &status["errors"][0];
        let error = match &reason["code"] {
            Value::Number(code) => Some(code.to_string()),
            other => other.as_str().or_else(|| reason["title"].as_str()).map(str::to_owned),
        };
        push::delivery(db, scope, id, next, error.as_deref()).await?;
    }
    let contacts = message::contacts(value);
    for raw in value["messages"].as_array().into_iter().flatten() {
        let Some(mut observation) = message::parse(raw, &account.allowed) else { continue };
        let (message, media) = observation.observed(&account.number, &contacts);
        let source = push::record(db, scope, message, media).await.map_err(|_| ApiError::internal())?;
        let admission = admit_observed_text(db, scope, source).await.map_err(|_| ApiError::internal())?;
        if matches!(admission, Admission::Unavailable) {
            // Only archive-only or already admitted inputs may be acknowledged without a round.
            let input = external_ingress::input::lock_input(db, scope, source).await.map_err(|_| ApiError::internal())?;
            use external_ingress::input::InputStatus;
            if !matches!(input.status(), InputStatus::DreamOnly | InputStatus::Admitted) {
                return Err(reject(StatusCode::SERVICE_UNAVAILABLE));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
