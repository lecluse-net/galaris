//! Saved-account discovery for the human connection editor.

use std::time::Duration;

use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    routing::get,
};
use serde_json::Value;

use super::imap::{self, Failure, Folder, Security, Settings};
use crate::{
    app::connection::runtime::{self, ConnectionValues},
    core::{
        authorize,
        http::{ApiError, AppState, localized},
        params::crypto::Encryption,
        user::Actor,
    },
};

const GLOBAL: &str = "AGENT_MANAGE_ALL";

#[cfg(test)]
mod tests;
mod access;
pub(crate) async fn test_saved_connection(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    id: i32,
) -> Result<(), ApiError> {
    access::probe(state, actor, headers, id, Transport::System).await.map(|_| ())
}

#[derive(Clone)]
enum Transport {
    System,
    #[cfg(test)]
    Fixture(std::sync::Arc<rustls::ClientConfig>),
}

pub(super) fn routes() -> Router<AppState> {
    router(Transport::System)
}

fn router(transport: Transport) -> Router<AppState> {
    Router::new().merge(access::routes(transport.clone())).route(
        "/api/mail/connections/{connection_id}/mailboxes",
        get(
            move |State(state): State<AppState>,
                  actor: Actor,
                  headers: HeaderMap,
                  Path(connection): Path<i32>| async move {
                mailboxes(&state, &actor, &headers, connection, transport).await
            },
        ),
    )
}

#[derive(PartialEq, Eq)]
struct Snapshot {
    agent: i32,
    service: i32,
    active: bool,
    settings: Settings,
}

async fn snapshot(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    connection: i32,
) -> Result<Snapshot, ApiError> {
    actor.require_web_session(headers)?;
    let mut tx = state.pool.begin().await?;
    actor.lock_shared_identity(&mut tx, headers).await?;
    let grants = authorize::lock_granted_codes_in(
        &mut tx,
        actor.user.id,
        actor.role_id,
        &["CONNECTION_EDIT", GLOBAL],
    )
    .await?;
    if !grants.contains("CONNECTION_EDIT") {
        return Err(authorize::missing_privileges(headers, &["CONNECTION_EDIT"]));
    }
    let global = grants.contains(GLOBAL);
    let account = runtime::managed_mail_account(&mut tx, connection, actor, global, headers)
        .await?
        .ok_or_else(|| provider_error(headers, Failure::Configuration))?;
    let settings = configuration(
        &account.protocol,
        &account.values,
        state.encryption.as_deref(),
    )
    .map_err(|error| provider_error(headers, error))?;
    tx.commit().await?;
    Ok(Snapshot {
        agent: account.agent_id,
        service: account.service_id,
        active: account.active,
        settings,
    })
}

async fn mailboxes(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    connection: i32,
    transport: Transport,
) -> Result<Json<Vec<Folder>>, ApiError> {
    let initial = snapshot(state, actor, headers, connection).await?;
    let result = match transport {
        Transport::System => imap::discover(initial.settings.clone()).await,
        #[cfg(test)]
        Transport::Fixture(trust) => {
            imap::discover_with_trust(initial.settings.clone(), trust).await
        }
    };
    // Nothing remains locked during provider I/O. Ignore late replies if
    // authentication, edit rights, ownership or effective settings changed.
    if snapshot(state, actor, headers, connection).await? != initial {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            localized(
                headers,
                [
                    "Mail connection changed while loading folders",
                    "La connexion mail a changé pendant le chargement des dossiers",
                    "加载邮箱文件夹期间连接已更改",
                ],
            ),
        ));
    }
    result
        .map(Json)
        .map_err(|error| provider_error(headers, error))
}

fn provider_error(headers: &HeaderMap, error: Failure) -> ApiError {
    let (status, descriptions) = match error {
        Failure::Configuration => (
            StatusCode::BAD_REQUEST,
            [
                "Save a valid Mail connection before loading folders",
                "Enregistrez une connexion mail valide avant de charger les dossiers",
                "请先保存有效的邮件连接，再加载文件夹",
            ],
        ),
        Failure::Timeout => (
            StatusCode::GATEWAY_TIMEOUT,
            [
                "Mail provider timed out",
                "Le fournisseur de messagerie n’a pas répondu à temps",
                "邮件服务提供商响应超时",
            ],
        ),
        Failure::Unavailable => (
            StatusCode::BAD_GATEWAY,
            [
                "Mail provider unavailable",
                "Fournisseur de messagerie indisponible",
                "邮件服务提供商不可用",
            ],
        ),
    };
    ApiError::new(status, localized(headers, descriptions))
}

fn required(value: Option<String>) -> Result<String, Failure> {
    let value = value.as_deref().map(str::trim).unwrap_or_default();
    if value.is_empty() || value.bytes().any(|byte| byte.is_ascii_control()) {
        return Err(Failure::Configuration);
    }
    Ok(value.to_owned())
}

fn wire_number(value: Option<String>, default: u64) -> Result<u64, Failure> {
    let Some(value) = value.as_deref().filter(|value| !value.is_empty()) else {
        return Ok(default);
    };
    let value = value.trim();
    let value = value.strip_prefix('+').unwrap_or(value);
    if value
        .split('_')
        .any(|part| part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()))
    {
        return Err(Failure::Configuration);
    }
    value
        .replace('_', "")
        .parse::<u64>()
        .ok()
        .filter(|value| *value != 0)
        .ok_or(Failure::Configuration)
}

pub(super) fn configuration(
    protocol: &Value,
    values: &ConnectionValues,
    encryption: Option<&Encryption>,
) -> Result<Settings, Failure> {
    endpoint(protocol, values, encryption, false)
}

pub(super) fn smtp_configuration(
    protocol: &Value,
    values: &ConnectionValues,
    encryption: &Encryption,
) -> Result<Settings, Failure> {
    endpoint(protocol, values, Some(encryption), true)
}

fn endpoint(
    protocol: &Value,
    values: &ConnectionValues,
    encryption: Option<&Encryption>,
    smtp: bool,
) -> Result<Settings, Failure> {
    let (host, port, default_port, security, login, secret) = if smtp {
        (
            "smtp_host",
            "smtp_port",
            465,
            "smtp_security",
            "smtp_username",
            "smtp_password",
        )
    } else {
        (
            "imap_host",
            "imap_port",
            993,
            "imap_security",
            "imap_username",
            "imap_password",
        )
    };
    let object = protocol.as_object().ok_or(Failure::Configuration)?;
    let bindings = object
        .get("param_map")
        .filter(|value| !value.is_null())
        .map(|value| value.as_object().ok_or(Failure::Configuration))
        .transpose()?;
    let provider = object
        .get("settings")
        .filter(|value| !value.is_null())
        .map(|value| value.as_object().ok_or(Failure::Configuration))
        .transpose()?
        .filter(|entry| !entry.is_empty());
    let binding = |name, default| {
        bindings
            .and_then(|entry| entry.get(name))
            .map_or(Ok(default), |value| {
                value.as_str().ok_or(Failure::Configuration)
            })
    };
    let effective = |name| {
        values
            .effective_value(name, encryption)
            .map_err(|_| Failure::Configuration)
    };
    let nonsecret = |name| {
        if values.is_secret(name) {
            return Err(Failure::Configuration);
        }
        effective(name)
    };
    let setting = |name| match provider {
        None => nonsecret(name),
        Some(entry) => match entry.get(name) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(value)) => Ok(Some(value.clone())),
            Some(Value::Number(value)) => Ok(Some(value.to_string())),
            Some(_) => Err(Failure::Configuration),
        },
    };
    let email = required(nonsecret(binding("email_address", "email_address")?)?)?;
    if !email.split_once('@').is_some_and(|(user, domain)| {
        !user.is_empty()
            && !domain.is_empty()
            && !domain.contains('@')
            && !email.contains(char::is_whitespace)
    }) {
        return Err(Failure::Configuration);
    }
    let password = binding(secret, "password")?;
    if !values.is_secret(password) {
        return Err(Failure::Configuration);
    }
    Ok(Settings {
        host: required(setting(host)?)?,
        port: wire_number(setting(port)?, default_port)?
            .try_into()
            .map_err(|_| Failure::Configuration)?,
        security: match setting(security)?
            .as_deref()
            .filter(|value| !value.is_empty())
        {
            None => Security::Tls,
            Some(value) if value.trim().eq_ignore_ascii_case("tls") => Security::Tls,
            Some(value) if value.trim().eq_ignore_ascii_case("starttls") => Security::StartTls,
            Some(_) => return Err(Failure::Configuration),
        },
        username: required(nonsecret(binding(login, "email_address")?)?)?,
        password: required(effective(password)?)?,
        connect_timeout: Duration::from_secs(
            wire_number(setting("connect_timeout_s")?, 10)?,
        ),
        operation_timeout: Duration::from_secs(
            wire_number(setting("operation_timeout_s")?, 30)?,
        ),
    })
}

#[test]
fn configured_mail_delays_are_only_limited_by_the_timer_representation() {
    assert_eq!(wire_number(Some("100_000".into()), 30), Ok(100_000));
    assert_eq!(wire_number(None, 30), Ok(30));
    assert_eq!(
        wire_number(Some("bad".into()), 30),
        Err(Failure::Configuration)
    );
}
