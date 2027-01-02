//! Exercise only active bindings matching the selected provider. A diagnostic
//! never starts a listener or advances the inbound journal.
use super::{
    VerifiedArchive,
    catalogue::{self, protocol},
    external_ingress, remote, verify_archive,
};
use crate::core::{
    authorize,
    http::{ApiError, AppState},
    params,
    user::Actor,
};
use axum::http::HeaderMap;
use chrono::{DateTime, Utc};
use serde_json::{Value, json};

#[derive(sqlx::FromRow)]
struct Account {
    connection_id: i32,
    agent_id: i32,
    service_id: i32,
    internal_ready: bool,
    protocol: Option<String>,
    mail: bool,
    receiving: Option<bool>,
    last_received_at: Option<DateTime<Utc>>,
}
pub(super) const ACCESS: &[&str] = &["MESSAGING_CONFIG_EDIT"];

async fn accounts(
    state: &AppState,
    id: Option<i32>,
) -> Result<(Vec<&'static str>, Vec<Account>), sqlx::Error> {
    // All internal probes are local projections from the same locked policy.
    // Release every lock before a remote diagnostic starts.
    let mut db = state.pool.begin().await?;
    let raw = catalogue::lock_channels(&mut db).await?;
    let rows = sqlx::query_as(concat!(
        "SELECT c.id AS connection_id,c.agent_id,c.service_id,
                s.messenger_config->>'service' AS protocol,
                nullif(s.mail_config,'null'::jsonb) IS NOT NULL AS mail,
                l.available AS receiving,l.last_event_at AS last_received_at,
                (a.id IS NOT NULL AND s.code='chat' AND ",
        include_str!("channel_enabled.sql"),
        ") AS internal_ready
         FROM public.connections c JOIN public.services s ON s.id=c.service_id
         LEFT JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL
         LEFT JOIN public.messenger_listener_state l ON l.connection_id=c.id ",
        include_str!("channel_setting.sql"),
        " WHERE c.active AND ($1::integer IS NULL OR c.id=$1)
           AND (s.messenger_config->>'service' IS NOT NULL OR nullif(s.mail_config,'null'::jsonb) IS NOT NULL)
         ORDER BY c.id"
    ))
    .bind(id)
    .fetch_all(&mut *db)
    .await?;
    db.commit().await?;
    Ok((catalogue::enabled(raw.as_deref()), rows))
}

async fn enabled(state: &AppState) -> Result<Vec<&'static str>, sqlx::Error> {
    let configured = params::stored_value_in(&state.pool, catalogue::CHANNELS).await?;
    Ok(catalogue::enabled(configured.as_deref()))
}

pub(super) async fn test(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    provider: Option<&str>,
) -> Result<Value, ApiError> {
    let selected = provider.map(|name| match protocol(name) {
        Some(registered) => registered,
        None => name,
    });
    let (channels, accounts) = accounts(state, None).await?;
    let mut connections = Vec::new();
    for account in accounts {
        let platform = account.protocol.as_deref().and_then(protocol);
        let Some(kind) = channels.iter().copied().find(|&kind| {
            selected.is_none_or(|value| value == kind)
                && (platform == Some(kind) || kind == "mail" && account.mail)
        }) else {
            continue;
        };
        let result = if kind == "internal" {
            account.internal_ready.then(|| {
                let identity = format!("agent:{}", account.agent_id);
                (identity.clone(), identity)
            })
        } else {
            authorize::require_any(&state.pool, actor, headers, ACCESS).await?;
            if !enabled(state).await?.contains(&kind) {
                continue;
            }
            let result = probe(state, &account, kind).await?;
            if !enabled(state).await?.contains(&kind) {
                continue;
            }
            result
        };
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
    authorize::require_any(&state.pool, actor, headers, ACCESS).await?;
    Ok(
        json!({"provider":selected.unwrap_or("multi"),"ok":!connections.is_empty()&&connections.iter().all(|item|item["ok"]==true),
        "connections":connections}),
    )
}

pub(crate) async fn test_saved_connection(state: &AppState, id: i32) -> Option<bool> {
    let (channels, mut accounts) = accounts(state, Some(id)).await.ok()?;
    let account = accounts.pop()?;
    let kind = protocol(account.protocol.as_deref()?)?;
    if kind == "internal" {
        return None;
    }
    if kind != "mail" && !channels.contains(&kind) {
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
            "whatsapp" => whatsapp(state, account).await?.map(|id| (id.clone(), id)),
            "telegram" => super::adapters::telegram::check_connection(state, scope).await,
            "mail" => super::adapters::mail::check_connection(state, scope).await,
            "one_bot" => super::adapters::one_bot::directory(state, scope, None)
                .await
                .map(|(id, label, _)| (id, label)),
            protocol if protocol == "matrix" || Some(protocol) == crate::modules::ROOM_PROTOCOL => {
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
    tokio::select! {
        _ = state.shutdown.cancelled() => Ok(None),
        result = crate::core::settings::remote_control(20, attempt) => result.unwrap_or(Ok(None)),
    }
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
    if external_ingress::lock_scope(&mut db, scope).await.is_err() {
        return Ok(None);
    }
    let identity = super::adapters::whatsapp::current_number(&mut db, scope, key, &proof).await?;
    db.commit().await?;
    Ok(identity)
}
