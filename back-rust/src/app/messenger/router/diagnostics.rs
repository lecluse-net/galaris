//! Exercise only active bindings matching the selected provider. A diagnostic
//! never starts a listener or advances the inbound journal.
use super::directory::protocol;
use super::*;
use crate::app::connection::messenger_account::messenger_values_in;
use crate::app::messenger::{
    VerifiedArchive, external_ingress, native_input, remote, verify_archive,
};
use chrono::{DateTime, Utc};
use serde_json::json;

#[derive(Deserialize)]
pub(super) struct Probe {
    provider: Option<String>,
}

#[derive(sqlx::FromRow)]
struct Account {
    connection_id: i32,
    agent_id: i32,
    service_id: i32,
    code: String,
    protocol: Option<String>,
    mail: bool,
    receiving: Option<bool>,
    last_received_at: Option<DateTime<Utc>>,
}
const ACCESS: &[&str] = &["MESSAGING_CONFIG_EDIT"];

async fn accounts(state: &AppState, id: Option<i32>) -> Result<Vec<Account>, sqlx::Error> {
    sqlx::query_as(
        "SELECT c.id AS connection_id,c.agent_id,c.service_id,s.code,
                s.messenger_config->>'service' AS protocol,
                nullif(s.mail_config,'null'::jsonb) IS NOT NULL AS mail,
                l.available AS receiving,l.last_event_at AS last_received_at
         FROM connections c JOIN services s ON s.id=c.service_id
         LEFT JOIN messenger_listener_state l ON l.connection_id=c.id
         WHERE c.active AND ($1::integer IS NULL OR c.id=$1)
           AND (s.messenger_config->>'service' IS NOT NULL OR nullif(s.mail_config,'null'::jsonb) IS NOT NULL)
         ORDER BY c.id")
    .bind(id).fetch_all(&state.pool).await
}

async fn enabled(state: &AppState) -> Result<Vec<&'static str>, sqlx::Error> {
    let configured = params::stored_value(&state.pool, "MESSENGER_ENABLED_CHANNELS").await?;
    Ok(catalogue::enabled(configured.as_deref()))
}

pub(super) async fn test(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    query: Result<Query<Probe>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, ACCESS).await?;
    let invalid = || ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid provider");
    let Query(query) = query.map_err(|_| invalid())?;
    if let Some(value) = &query.provider
        && (value.len() > 64
            || !value.starts_with(|c: char| c.is_ascii_lowercase())
            || !value
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_'))
    {
        return Err(invalid());
    }
    let selected = query.provider.as_deref().map(|name| match protocol(name) {
        Some(registered) => registered,
        None => name,
    });
    let channels = enabled(&state).await?;
    let mut connections = Vec::new();
    for account in accounts(&state, None).await? {
        let platform = account.protocol.as_deref().and_then(protocol);
        let Some(kind) = channels.iter().copied().find(|&kind| {
            selected.is_none_or(|value| value == kind)
                && (platform == Some(kind) || kind == "mail" && account.mail)
        }) else {
            continue;
        };
        authorize::require_any(&state.pool, &actor, &headers, ACCESS).await?;
        if !enabled(&state).await?.contains(&kind) {
            continue;
        }
        let result = probe(&state, &account, kind).await?;
        if !enabled(&state).await?.contains(&kind) {
            continue;
        }
        let ok = result.is_some();
        let (identity, detail) = result.unwrap_or_else(|| {
            (
                String::new(),
                if kind == "internal" {
                    "The Chat connection is unavailable.".to_owned()
                } else {
                    format!("{kind} identity verification failed.")
                },
            )
        });
        connections.push(
            json!({"connection_id":account.connection_id,"agent_id":account.agent_id,
            "provider":kind,"ok":ok,"identity":identity,"detail":detail,
            "receiving":account.receiving,"last_received_at":account.last_received_at}),
        );
    }
    authorize::require_any(&state.pool, &actor, &headers, ACCESS).await?;
    Ok(Json(
        json!({"provider":selected.unwrap_or("multi"),"ok":!connections.is_empty()&&connections.iter().all(|item|item["ok"]==true),
        "connections":connections}),
    ))
}

pub(crate) async fn test_saved_connection(state: &AppState, id: i32) -> Option<bool> {
    let account = accounts(state, Some(id)).await.ok()?.pop()?;
    let kind = protocol(account.protocol.as_deref()?)?;
    if kind == "internal" {
        return None;
    }
    if kind != "mail" && !enabled(state).await.ok()?.contains(&kind) {
        return Some(false);
    }
    Some(probe(state, &account, kind).await.ok().flatten().is_some())
}

async fn probe(
    state: &AppState,
    account: &Account,
    kind: &'static str,
) -> Result<Option<(String, String)>, sqlx::Error> {
    let scope = external_ingress::Scope {
        connection_id: account.connection_id,
        agent_id: account.agent_id,
        service_id: account.service_id,
        protocol: kind,
    };
    let attempt = async {
        Ok(match kind {
            "internal" => {
                let mut db = state.pool.begin().await?;
                let available:bool=sqlx::query_scalar(
                    "SELECT EXISTS(SELECT FROM connections c JOIN agents a ON a.id=c.agent_id
                     WHERE c.id=$1 AND c.agent_id=$2 AND c.service_id=$3 AND c.active AND a.deleted_at IS NULL)")
                    .bind(account.connection_id).bind(account.agent_id).bind(account.service_id).fetch_one(&mut *db).await?;
                let active = available
                    && account.code == "chat"
                    && native_input::channel_enabled(&mut db).await?
                    && native_input::connection_channel_enabled(
                        &mut db,
                        account.service_id,
                        account.connection_id,
                    )
                    .await?;
                db.commit().await?;
                active.then(|| {
                    let identity = format!("agent:{}", account.agent_id);
                    (identity.clone(), identity)
                })
            }
            "whatsapp" => whatsapp(state, account).await?.map(|id| (id.clone(), id)),
            "telegram" => crate::bridge::telegram::check_connection(state, scope).await,
            "mail" => crate::bridge::mail::check_connection(state, scope).await,
            "one_bot" => crate::bridge::one_bot::directory(state, scope, None)
                .await
                .map(|(id, label, _)| (id, label)),
            "matrix" | "nextcloud_talk" => {
                let Some(binding) = remote::Account::load(state, scope).await else {
                    return Ok(None);
                };
                let Some((id, detail, _)) = remote::query(&binding, None).await else {
                    return Ok(None);
                };
                let mut tx = state.pool.begin().await?;
                let verified = binding.current(&mut tx).await;
                tx.commit().await?;
                verified.then_some((id, detail))
            }
            _ => None,
        })
    };
    tokio::time::timeout(std::time::Duration::from_secs(20), attempt)
        .await
        .unwrap_or(Ok(None))
}

async fn whatsapp(state: &AppState, account: &Account) -> Result<Option<String>, sqlx::Error> {
    let Some(key) = state.encryption.as_deref() else {
        return Ok(None);
    };
    let scope = external_ingress::Scope {
        connection_id: account.connection_id,
        agent_id: account.agent_id,
        service_id: account.service_id,
        protocol: "whatsapp",
    };
    let Some(VerifiedArchive::WhatsApp(proof)) = verify_archive(
        state,
        scope.agent_id,
        scope.connection_id,
        scope.service_id,
        scope.protocol,
    )
    .await
    else {
        return Ok(None);
    };
    let mut db = state
        .pool
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ")
        .await?;
    if external_ingress::lock_scope(&mut db, scope).await.is_err()
        || proof.current(&mut db, scope.agent_id, key).await? != Some(scope.connection_id)
    {
        return Ok(None);
    }
    let identity = messenger_values_in(
        &mut db,
        scope.connection_id,
        scope.service_id,
        scope.agent_id,
        scope.protocol,
        &["phone_number_id"],
    )
    .await?
    .and_then(|values| values.value("phone_number_id", Some(key)).ok().flatten());
    db.commit().await?;
    Ok(identity)
}
