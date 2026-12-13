//! Interactive MCP grants share a single pending authorization with Calendar.
//! Only a hash of the state is stored in the clear. A late provider response
//! must never replace a newer authorization or undo a disconnect.
use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    routing::post,
};
use chrono::Utc;
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{PgConnection, Postgres, Transaction};
use url::Url;

use super::{
    administration,
    calendar_oauth::{self, Callback, browser_write, hash, read, same_value, secret, write},
    management_read::Metadata,
    mcp_oauth,
    runtime::ConnectionValues,
};
use crate::{
    app::services::management_read::connection_configuration,
    core::{
        http::{ApiError, AppState},
        params::crypto::Encryption,
        user::Actor,
    },
};

mod discovery;
pub(super) use discovery::start;

pub(super) fn routes() -> Router<AppState> {
    calendar_oauth::routes().route("/api/connections/{id}/oauth/device", post(device))
}

pub(super) fn invalid() -> ApiError {
    ApiError::new(
        StatusCode::BAD_REQUEST,
        "Invalid or expired OAuth authorization",
    )
}
fn unavailable() -> ApiError {
    ApiError::new(StatusCode::BAD_REQUEST, "OAuth provider unavailable")
}
fn now() -> f64 {
    Utc::now().timestamp_millis() as f64 / 1000.0
}

pub(super) struct Resource {
    address: String,
    binding: String,
}

pub(super) async fn resource(
    db: &mut PgConnection,
    account: &Metadata,
    key: &Encryption,
) -> Result<Resource, ApiError> {
    let template = sqlx::query_scalar::<_, String>(
        "SELECT mcp_config->>'url' FROM public.services WHERE id=$1
           AND mcp_config->'auth'->>'type'='oauth' AND mcp_config->>'type' IS DISTINCT FROM 'stdio'
           AND mcp_config->>'url' IS NOT NULL",
    )
    .bind(account.service_id)
    .fetch_optional(&mut *db)
    .await?
    .ok_or_else(invalid)?;
    let mut address = String::new();
    if template.contains("${connection:") {
        let values = sqlx::query_as::<_, ConnectionValues>(
            "SELECT s.connection_schema AS schema,s.global_params AS globals,
             COALESCE((SELECT jsonb_object_agg(p.param_name,p.param_value)
                       FROM public.connection_params p WHERE p.connection_id=c.id),'{}') AS locals
             FROM public.connections c JOIN public.services s ON s.id=c.service_id
             WHERE c.id=$1 AND c.agent_id=$2 AND c.service_id=$3",
        )
        .bind(account.id)
        .bind(account.agent_id)
        .bind(account.service_id)
        .fetch_optional(db)
        .await?
        .ok_or_else(invalid)?;
        let mut rest = template.as_str();
        while let Some((prefix, reference)) = rest.split_once("${connection:") {
            let (field, suffix) = reference.split_once('}').ok_or_else(invalid)?;
            let value = values
                .effective_value(field, Some(key))
                .map_err(|_| invalid())?
                .filter(|s| !s.is_empty())
                .ok_or_else(invalid)?;
            address.push_str(prefix);
            address.push_str(&value);
            if address.len() > 8192 {
                return Err(invalid());
            }
            rest = suffix;
        }
        address.push_str(rest);
    } else {
        address.clone_from(&template);
    }
    let url = endpoint(&address)?;
    if url.query().is_some()
        || url.path().starts_with("/api/services/desktop-mcp/")
        || url.origin() != endpoint(&template)?.origin()
    {
        return Err(invalid());
    }
    let binding = hash(&format!(
        "{}:{}:{}",
        account.agent_id, account.service_id, address
    ));
    Ok(Resource { address, binding })
}

fn endpoint(address: &str) -> Result<Url, ApiError> {
    let url = Url::parse(address).map_err(|_| invalid())?;
    if !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || !(url.scheme() == "https"
            || url.scheme() == "http"
                && matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]")))
    {
        return Err(invalid());
    }
    Ok(url)
}

fn bound(grant: &Value, resource: &Resource) -> bool {
    grant.get("purpose").is_none_or(|v| v == "mcp")
        && grant["binding"].as_str() == Some(resource.binding.as_str())
        && grant["server_url"].as_str() == Some(resource.address.as_str())
}
pub(super) fn usable(grant: &Value, resource: &Resource) -> bool {
    bound(grant, resource)
        && grant["token"]["access_token"]
            .as_str()
            .is_some_and(|s| !s.is_empty())
        && (grant["token_expires_at"].is_null()
            || grant["token_expires_at"]
                .as_f64()
                .is_some_and(|expiry| expiry > now())
            || grant["token"]["refresh_token"]
                .as_str()
                .is_some_and(|s| !s.is_empty()))
}

async fn checked_account<'a>(
    state: &'a AppState,
    actor: &Actor,
    headers: &HeaderMap,
    id: i32,
) -> Result<(Transaction<'a, Postgres>, Metadata), ApiError> {
    let (mut tx, global) = browser_write(state, actor, headers).await?;
    let account = administration::lock_account(&mut tx, id, None, actor, global, headers).await?;
    let config = connection_configuration(&mut tx, account.service_id)
        .await?
        .ok_or_else(|| administration::missing(headers))?;
    administration::editable(&config, None, headers)?;
    if !account.active {
        return Err(invalid());
    }
    Ok((tx, account))
}

async fn response_body(mut response: reqwest::Response) -> Result<Value, ApiError> {
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| unavailable())? {
        if bytes.len() + chunk.len() > 128 * 1024 {
            return Err(invalid());
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map_err(|_| invalid())
}

async fn store_token(
    db: &mut PgConnection,
    id: i32,
    key: &Encryption,
    mut grant: Value,
    token: Value,
) -> Result<(), ApiError> {
    if !token["token_type"]
        .as_str()
        .is_some_and(|s| s.eq_ignore_ascii_case("bearer"))
        || !token["access_token"]
            .as_str()
            .is_some_and(|s| !s.is_empty() && s.len() <= 65536)
    {
        return Err(invalid());
    }
    grant["token_expires_at"] = if token["expires_in"].is_null() {
        Value::Null
    } else {
        json!(now() + token["expires_in"].as_u64().ok_or_else(invalid)? as f64)
    };
    grant["token"] = token;
    sqlx::query(r#"UPDATE public.connection_oauth SET "grant"=$2, pending=NULL,state_hash=NULL,expires_at=NULL WHERE connection_id=$1"#)
        .bind(id).bind(write(&grant,key)?).execute(db).await?;
    Ok(())
}

pub(super) async fn complete(
    worker: super::refresh::Worker,
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    mut tx: Transaction<'_, Postgres>,
    account: Metadata,
    mut pending: Value,
    state_hash: &str,
    data: Callback,
) -> Result<StatusCode, ApiError> {
    if pending["user_id"] != actor.user.id || !pending["device"].is_null() {
        return Err(invalid());
    }
    let id = account.id;
    let key = secret(state)?;
    let current = resource(&mut tx, &account, key).await?;
    let generation = format!("mcp:{state_hash:.60}");
    sqlx::query("UPDATE public.connection_oauth SET pending=NULL,expires_at=NULL,state_hash=$2 WHERE connection_id=$1")
        .bind(id).bind(&generation).execute(&mut *tx).await?;
    tx.commit().await?;
    let grant = pending["grant"].take();
    if !data.error.is_empty()
        || data.code.is_empty()
        || !account.active
        || !bound(&grant, &current)
        || (!data.iss.is_empty()
            && endpoint(&data.iss)? != endpoint(grant["issuer"].as_str().ok_or_else(invalid)?)?)
    {
        return Err(invalid());
    }
    let response = mcp_oauth::request_grant(
        &grant,
        &[
            ("grant_type", "authorization_code"),
            ("code", &data.code),
            (
                "redirect_uri",
                pending["redirect_uri"].as_str().ok_or_else(invalid)?,
            ),
            (
                "code_verifier",
                pending["verifier"].as_str().ok_or_else(invalid)?,
            ),
        ],
    )
    .await
    .ok_or_else(unavailable)?;
    if response.status() != StatusCode::OK {
        return Err(invalid());
    }
    let token = response_body(response).await?;
    let (mut tx, account) = checked_account(state, actor, headers, id).await?;
    let live=sqlx::query_scalar::<_,i32>("SELECT connection_id FROM public.connection_oauth WHERE connection_id=$1 AND state_hash=$2 AND pending IS NULL FOR UPDATE")
        .bind(id).bind(generation).fetch_optional(&mut *tx).await?;
    if live.is_none() || !bound(&grant, &resource(&mut tx, &account, key).await?) {
        return Err(invalid());
    }
    store_token(&mut tx, id, key, grant, token).await?;
    tx.commit().await?;
    Box::pin(super::refresh::after_change(
        worker,
        state,
        &[account.agent_id],
    ))
    .await;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct Poll {
    state: String,
}
fn waiting(seconds: u64) -> Json<Value> {
    Json(json!({"connected":false,"interval":seconds}))
}

async fn device(
    worker: super::refresh::Worker,
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
    Json(poll): Json<Poll>,
) -> Result<Json<Value>, ApiError> {
    let (mut tx, account) = checked_account(&state, &actor, &headers, id).await?;
    if !(20..=256).contains(&poll.state.len()) {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid OAuth state length",
        ));
    }
    let key = secret(&state)?;
    let generation = hash(&poll.state);
    let (saved,stored_hash)=sqlx::query_as::<_,(String,String)>(
        "SELECT pending,state_hash FROM public.connection_oauth WHERE connection_id=$1
         AND pending IS NOT NULL AND state_hash IS NOT NULL AND expires_at>clock_timestamp() FOR UPDATE")
        .bind(id).fetch_optional(&mut *tx).await?.ok_or_else(invalid)?;
    if !same_value(&generation, &stored_hash) {
        return Err(invalid());
    }
    let mut pending = read::<Value>(&saved, key)?;
    if pending["user_id"] != actor.user.id
        || !bound(&pending["grant"], &resource(&mut tx, &account, key).await?)
    {
        return Err(invalid());
    }
    let interval = pending["device"]["interval"].as_u64().ok_or_else(invalid)?;
    let remaining = pending["device"]["next_poll_at"]
        .as_f64()
        .ok_or_else(invalid)?
        - now();
    if remaining > 0.0 {
        return Ok(waiting(remaining as u64 + 1));
    }
    pending["device"]["next_poll_at"] = json!(now() + interval as f64);
    let reservation = write(&pending, key)?;
    sqlx::query("UPDATE public.connection_oauth SET pending=$2 WHERE connection_id=$1")
        .bind(id)
        .bind(&reservation)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    let reply = mcp_oauth::request_grant(
        &pending["grant"],
        &[
            ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
            (
                "device_code",
                pending["device"]["device_code"]
                    .as_str()
                    .ok_or_else(invalid)?,
            ),
        ],
    )
    .await
    .ok_or_else(unavailable)?;
    let status = reply.status();
    let data = response_body(reply).await?;
    let (mut tx, account) = checked_account(&state, &actor, &headers, id).await?;
    let live=sqlx::query_scalar::<_,i32>("SELECT connection_id FROM public.connection_oauth
        WHERE connection_id=$1 AND pending=$2 AND state_hash=$3 AND expires_at>clock_timestamp() FOR UPDATE")
        .bind(id).bind(reservation).bind(generation).fetch_optional(&mut *tx).await?;
    if live.is_none() || !bound(&pending["grant"], &resource(&mut tx, &account, key).await?) {
        return Err(invalid());
    }
    if status == StatusCode::OK {
        store_token(&mut tx, id, key, pending["grant"].take(), data).await?;
        tx.commit().await?;
        Box::pin(super::refresh::after_change(
            worker,
            &state,
            &[account.agent_id],
        ))
        .await;
        return Ok(Json(json!({"connected":true,"interval":5})));
    }
    match data["error"].as_str() {
        Some("authorization_pending") => Ok(waiting(interval)),
        Some("slow_down") => {
            let interval = interval.saturating_add(5);
            pending["device"]["interval"] = json!(interval);
            pending["device"]["next_poll_at"] = json!(now() + interval as f64);
            sqlx::query("UPDATE public.connection_oauth SET pending=$2 WHERE connection_id=$1")
                .bind(id)
                .bind(write(&pending, key)?)
                .execute(&mut *tx)
                .await?;
            tx.commit().await?;
            Ok(waiting(interval))
        }
        _ => {
            if matches!(status.as_u16(), 400 | 401 | 403) {
                sqlx::query("UPDATE public.connection_oauth SET pending=NULL,state_hash=NULL,expires_at=NULL WHERE connection_id=$1")
                    .bind(id).execute(&mut *tx).await?;
                tx.commit().await?;
            }
            Err(invalid())
        }
    }
}
