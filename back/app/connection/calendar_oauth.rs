//! Calendar OAuth uses the same durable grant and PKCE callback as the legacy
//! connection backend. Credentials never travel through its public projection.

use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    routing::{get, post},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::{DateTime, Utc};
use reqwest::{Method, header};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{FromRow, PgConnection, PgPool};
use subtle::ConstantTimeEq;
use url::Url;

use super::{administration, management_read, oauth};
use crate::{
    app::services::{calendar, management_read as services},
    bridge::calendar::transport::{self, Authorization, Request},
    core::{
        authorize,
        http::{ApiError, AppState},
        params::crypto::Encryption,
        settings::Settings,
        user::Actor,
    },
};

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/api/connections/{id}/oauth",
            get(status).delete(disconnect),
        )
        .route("/api/connections/{id}/oauth/start", post(start))
        .route("/api/connections/{id}/oauth/callback", post(complete))
}

fn incorrect(message: &'static str) -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, message)
}

pub(super) fn secret(state: &AppState) -> Result<&Encryption, ApiError> {
    state.encryption.as_deref().ok_or_else(ApiError::internal)
}

pub(super) async fn browser_write<'a>(
    state: &'a AppState,
    actor: &Actor,
    headers: &HeaderMap,
) -> Result<(sqlx::Transaction<'a, sqlx::Postgres>, bool), ApiError> {
    actor.require_web_session(headers)?;
    authorize::require_any(&state.pool, actor, headers, &["CONNECTION_EDIT"]).await?;
    let mut tx = state.pool.begin().await?;
    actor.lock_web_session(&mut tx, headers).await?;
    if !authorize::lock_any(&mut tx, actor.user.id, actor.role_id, &["CONNECTION_EDIT"]).await? {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "Connection change not permitted",
        ));
    }
    let global =
        authorize::lock_any(&mut tx, actor.user.id, actor.role_id, &["AGENT_MANAGE_ALL"]).await?;
    Ok((tx, global))
}

pub(super) fn hash(value: &str) -> String {
    hex::encode(Sha256::digest(value.as_bytes()))
}

pub(super) fn random<const N: usize>() -> Result<String, ApiError> {
    let mut buffer = [0; N];
    getrandom::fill(&mut buffer).map_err(|_| ApiError::internal())?;
    Ok(URL_SAFE_NO_PAD.encode(buffer))
}

pub(super) fn same_value(left: &str, right: &str) -> bool {
    bool::from(left.as_bytes().ct_eq(right.as_bytes()))
}

fn endpoint(value: &str) -> Result<Url, ApiError> {
    transport::parse_https(value).map_err(|_| incorrect("Invalid Calendar OAuth endpoint"))
}

pub(super) fn redirect_uri(requested: Option<&str>) -> Result<String, ApiError> {
    let settings = Settings::from_env().map_err(|_| ApiError::internal())?;
    let configured =
        Url::parse(&settings.app_host).map_err(|_| incorrect("Invalid application origin"))?;
    let supplied = requested
        .map(Url::parse)
        .transpose()
        .map_err(|_| incorrect("Invalid browser origin"))?;
    let base = supplied.as_ref().unwrap_or(&configured);
    let loopback = matches!(base.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    if base.host().is_none()
        || !base.username().is_empty()
        || base.password().is_some()
        || base.fragment().is_some()
        || base.query().is_some()
        || (base.scheme() != "https" && !(loopback && base.scheme() == "http"))
        || supplied.is_some()
            && (base.path() != "/" || (!loopback && base.origin() != configured.origin()))
    {
        return Err(incorrect("Invalid Calendar OAuth redirect origin"));
    }
    Ok(format!(
        "{}/connection/oauth-callback",
        base.as_str().trim_end_matches('/')
    ))
}

#[derive(Clone, Deserialize, Serialize)]
struct Client {
    client_id: String,
    client_secret: Option<String>,
    token_endpoint_auth_method: String,
    #[serde(default)]
    redirect_uris: Vec<String>,
}

#[derive(Clone, Deserialize, Serialize)]
struct Token {
    access_token: String,
    token_type: String,
    refresh_token: Option<String>,
    expires_in: Option<i64>,
    scope: Option<String>,
}

#[derive(Clone, Deserialize, Serialize)]
struct Grant {
    binding: String,
    server_url: String,
    resource_url: Option<String>,
    issuer: String,
    token_endpoint: String,
    client: Client,
    token: Option<Token>,
    token_expires_at: Option<f64>,
    purpose: String,
}

impl Grant {
    fn set_token(&mut self, mut token: Token) {
        if token.refresh_token.is_none() {
            token.refresh_token = self
                .token
                .as_ref()
                .and_then(|token| token.refresh_token.clone());
        }
        self.token_expires_at = token
            .expires_in
            .map(|duration| Utc::now().timestamp() as f64 + duration as f64);
        self.token = Some(token);
    }
}

#[derive(Deserialize, Serialize)]
struct Pending {
    grant: Grant,
    user_id: i32,
    verifier: String,
    redirect_uri: String,
}

struct Registration {
    grant: Grant,
    authorize: Url,
    scope: String,
    google: bool,
}

/// Python's legacy binding used sorted JSON with ASCII escapes and default
/// separators. Preserve it so existing encrypted grants can survive cutover.
fn legacy_json(value: &Value) -> String {
    match value {
        Value::Array(values) => format!(
            "[{}]",
            values
                .iter()
                .map(legacy_json)
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Value::Object(values) => {
            let sorted: std::collections::BTreeMap<_, _> = values.iter().collect();
            format!(
                "{{{}}}",
                sorted
                    .into_iter()
                    .map(|(key, value)| format!(
                        "{}: {}",
                        legacy_json(&json!(key)),
                        legacy_json(value)
                    ))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        }
        _ => value
            .to_string()
            .chars()
            .flat_map(|ch| {
                if ch.is_ascii() {
                    return vec![ch];
                }
                let mut units = [0; 2];
                ch.encode_utf16(&mut units)
                    .iter()
                    .flat_map(|value| format!("\\u{value:04x}").chars().collect::<Vec<_>>())
                    .collect()
            })
            .collect(),
    }
}

struct OAuthAccount {
    managed: Option<management_read::Metadata>,
    service_id: i32,
    active: bool,
    agent_id: Option<i32>,
    user_id: Option<i32>,
}

async fn selected_account(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    id: i32,
    actor: &Actor,
    global: bool,
    headers: &HeaderMap,
    lock: bool,
) -> Result<OAuthAccount, ApiError> {
    let personal = sqlx::query_as::<_, (i32, bool)>(
        "SELECT service_id,active FROM connections WHERE id=$1 AND user_id=$2",
    )
    .bind(id)
    .bind(actor.user.id)
    .fetch_optional(&mut **tx)
    .await?;
    if let Some((service_id, mut active)) = personal {
        if lock {
            if !super::capabilities::lock_service(tx, service_id).await? {
                return Err(administration::missing(headers));
            }
            active=sqlx::query_scalar("SELECT active FROM connections WHERE id=$1 AND user_id=$2 AND service_id=$3 FOR UPDATE")
                .bind(id).bind(actor.user.id).bind(service_id).fetch_optional(&mut **tx).await?
                .ok_or_else(||administration::missing(headers))?;
        }
        return Ok(OAuthAccount {
            managed: None,
            service_id,
            active,
            agent_id: None,
            user_id: Some(actor.user.id),
        });
    }
    let managed = if lock {
        administration::lock_account(tx, id, None, actor, global, headers).await?
    } else {
        management_read::managed_account(tx, i64::from(id), actor.user.id, global)
            .await?
            .ok_or_else(|| administration::missing(headers))?
    };
    Ok(OAuthAccount {
        service_id: managed.service_id,
        active: managed.active,
        agent_id: Some(managed.agent_id),
        user_id: None,
        managed: Some(managed),
    })
}

async fn registration(
    db: &mut PgConnection,
    connection: i32,
    agent: Option<i32>,
    user: Option<i32>,
    service: i32,
    key: &Encryption,
) -> Result<Registration, ApiError> {
    let binding = calendar::resolve_owner(db, agent, user, Some(connection), None, false)
        .await
        .map_err(|_| incorrect("Calendar OAuth is not configured"))?;
    let values = binding
        .parameters(
            db,
            &["url", "username", "client_id", "client_secret"],
            Some(key),
        )
        .await
        .map_err(|_| incorrect("Calendar OAuth is not configured"))?;
    let client = values
        .get("client_id")
        .filter(|value| !value.is_empty() && value.len() <= 2048)
        .ok_or_else(|| incorrect("Calendar OAuth client ID is required"))?;
    let client_secret = values
        .get("client_secret")
        .filter(|value| !value.is_empty())
        .cloned();
    let kind = binding.setting("source_kind").unwrap_or("caldav");
    let (resource, issuer, authorize, token, scope) = match kind {
        "google" => (
            "https://www.googleapis.com/calendar/v3/users/me/calendarList".into(),
            "https://accounts.google.com".into(),
            "https://accounts.google.com/o/oauth2/v2/auth".into(),
            "https://oauth2.googleapis.com/token".into(),
            "https://www.googleapis.com/auth/calendar".into(),
        ),
        "microsoft" => {
            let tenant = binding.setting("tenant").unwrap_or("common");
            if tenant.is_empty()
                || tenant.len() > 255
                || !tenant
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-'))
                || matches!(tenant, "." | "..")
            {
                return Err(incorrect("Invalid OAuth tenant"));
            }
            let base = format!("https://login.microsoftonline.com/{tenant}");
            ("https://graph.microsoft.com/v1.0/me/calendars".into(),
             format!("{base}/v2.0"),format!("{base}/oauth2/v2.0/authorize"),format!("{base}/oauth2/v2.0/token"),
             "offline_access https://graph.microsoft.com/Calendars.ReadWrite https://graph.microsoft.com/Calendars.ReadWrite.Shared".into())
        }
        "caldav" if binding.setting("auth_type") == Some("oauth") => {
            let resource = values
                .get("url")
                .ok_or_else(|| incorrect("Calendar OAuth resource is required"))?;
            if endpoint(resource)?.query().is_some() {
                return Err(incorrect("Invalid Calendar OAuth URL"));
            }
            (
                resource.clone(),
                binding.setting("issuer").unwrap_or_default().into(),
                binding
                    .setting("authorization_endpoint")
                    .unwrap_or_default()
                    .into(),
                binding.setting("token_endpoint").unwrap_or_default().into(),
                binding.setting("scope").unwrap_or_default().into(),
            )
        }
        _ => return Err(incorrect("Calendar OAuth is not configured")),
    };
    let authorize = endpoint(&authorize)?;
    let issuer = endpoint(&issuer)?.to_string();
    let token = endpoint(&token)?.to_string();
    let settings = serde_json::Map::from_iter(
        [
            "source_kind",
            "auth_type",
            "tenant",
            "issuer",
            "authorization_endpoint",
            "token_endpoint",
            "scope",
        ]
        .into_iter()
        .map(|name| (name.into(), json!(binding.setting(name)))),
    );
    let parameters = serde_json::Map::from_iter(
        ["url", "username", "client_id", "client_secret"]
            .into_iter()
            .filter(|role| binding.maps(role))
            .map(|role| (role.into(), json!(values.get(role)))),
    );
    let binding = hash(&legacy_json(&json!([
        agent.map_or_else(|| json!({"user":user}), |id| json!(id)),
        connection,
        service,
        resource,
        settings,
        parameters
    ])));
    let mode = if client_secret.is_some() {
        "client_secret_post"
    } else {
        "none"
    };
    let grant = Grant {
        binding,
        server_url: resource.clone(),
        resource_url: Some(resource),
        issuer,
        token_endpoint: token,
        client: Client {
            client_id: client.clone(),
            client_secret,
            token_endpoint_auth_method: mode.into(),
            redirect_uris: Vec::new(),
        },
        token: None,
        token_expires_at: None,
        purpose: "calendar".into(),
    };
    Ok(Registration {
        grant,
        authorize,
        scope,
        google: kind == "google",
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Purpose {
    Calendar,
    Mcp,
}
#[derive(Deserialize)]
struct Selection {
    purpose: Option<Purpose>,
}
impl Selection {
    fn is_calendar(&self) -> bool {
        matches!(self.purpose, Some(Purpose::Calendar))
    }
}

#[derive(FromRow)]
struct Row {
    mcp_grant: Option<String>,
    calendar_grant: Option<String>,
    pending: Option<String>,
    state_hash: Option<String>,
    expires_at: Option<DateTime<Utc>>,
}
async fn row(
    db: &mut PgConnection,
    connection: i32,
    lock: bool,
) -> Result<Option<Row>, sqlx::Error> {
    let tail = if lock { " FOR UPDATE" } else { "" };
    Ok(sqlx::query_as(&format!("SELECT \"grant\" AS mcp_grant,calendar_grant,pending,state_hash,expires_at FROM public.connection_oauth WHERE connection_id=$1{tail}"))
        .bind(connection).fetch_optional(db).await?)
}

pub(super) fn read<T: serde::de::DeserializeOwned>(
    value: &str,
    key: &Encryption,
) -> Result<T, ApiError> {
    let clear = key.decrypt(value).map_err(|_| ApiError::internal())?;
    serde_json::from_str(&clear).map_err(|_| incorrect("Invalid stored Calendar authorization"))
}

pub(super) fn write<T: Serialize>(value: &T, key: &Encryption) -> Result<String, ApiError> {
    Ok(key.encrypt(&serde_json::to_string(value).map_err(|_| ApiError::internal())?))
}

async fn status(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
    Query(selection): Query<Selection>,
) -> Result<Json<Value>, ApiError> {
    let calendar = selection.is_calendar();
    authorize::require_any(
        &state.pool,
        &actor,
        &headers,
        &["CONNECTION_ACCESS", "CONNECTION_EDIT"],
    )
    .await?;
    let mut tx = state.pool.begin().await?;
    let global = authorize::check_any_in(&mut *tx, &actor, &["AGENT_MANAGE_ALL"]).await?;
    let account = selected_account(&mut tx, id, &actor, global, &headers, false).await?;
    if !calendar && account.managed.is_none() {
        return Err(administration::missing(&headers));
    }
    let mut connected = false;
    let mut pending = false;
    let mut reconnect = false;
    if let Some(row) = row(&mut tx, id, false).await? {
        let key = secret(&state)?;
        pending = row.expires_at.is_some_and(|at| at > Utc::now())
            && row
                .pending
                .as_ref()
                .and_then(|value| read::<Value>(value, key).ok())
                .is_some_and(|p| (p["grant"]["purpose"] == "calendar") == calendar);
        if !calendar {
            let resource = oauth::resource(
                &mut tx,
                account.managed.as_ref().ok_or_else(oauth::invalid)?,
                key,
            )
            .await?;
            if let Some(stored) = row.mcp_grant {
                let grant = read::<Value>(&stored, key)?;
                connected = oauth::usable(&grant, &resource);
                reconnect = !connected;
            }
        } else if let Some(stored) = row.calendar_grant {
            let grant = read::<Grant>(&stored, key)?;
            let fresh = account.active
                && registration(
                    &mut tx,
                    id,
                    account.agent_id,
                    account.user_id,
                    account.service_id,
                    key,
                )
                .await
                .is_ok_and(|config| same_value(&config.grant.binding, &grant.binding));
            connected = fresh
                && grant.purpose == "calendar"
                && grant.token.as_ref().is_some_and(|token| {
                    grant
                        .token_expires_at
                        .is_none_or(|expires| expires > Utc::now().timestamp() as f64)
                        || token.refresh_token.is_some()
                });
            reconnect = !connected;
        }
    }
    tx.commit().await?;
    Ok(Json(
        json!({"connected":connected,"pending":pending,"reconnect_required":reconnect,"redirect_uri":redirect_uri(None)?}),
    ))
}

#[derive(Deserialize)]
struct Start {
    client: Option<Value>,
    browser_origin: Option<String>,
}

async fn start(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
    Query(selection): Query<Selection>,
    body: Option<Json<Start>>,
) -> Result<Json<Value>, ApiError> {
    actor.require_web_session(&headers)?;
    let key = secret(&state)?;
    let (mut tx, global) = browser_write(&state, &actor, &headers).await?;
    let account = selected_account(&mut tx, id, &actor, global, &headers, true).await?;
    let config = services::connection_configuration(&mut tx, account.service_id)
        .await?
        .ok_or_else(|| administration::missing(&headers))?;
    administration::editable(&config, None, &headers)?;
    if !selection.is_calendar() {
        let origin = body.as_ref().and_then(|b| b.browser_origin.as_deref());
        let callback = redirect_uri(origin)?;
        return oauth::start(
            &state,
            &actor,
            &headers,
            tx,
            account.managed.ok_or_else(oauth::invalid)?,
            callback,
            body.and_then(|b| b.0.client),
        )
        .await;
    }
    if !account.active {
        return Err(oauth::invalid());
    }
    let mut registration = registration(
        &mut tx,
        id,
        account.agent_id,
        account.user_id,
        account.service_id,
        key,
    )
    .await?;
    let redirect = redirect_uri(
        body.as_ref()
            .and_then(|body| body.browser_origin.as_deref()),
    )?;
    let state = random::<32>()?;
    let verifier = random::<64>()?;
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    let mut url = registration.authorize;
    {
        let mut query = url.query_pairs_mut();
        query
            .append_pair("response_type", "code")
            .append_pair("client_id", &registration.grant.client.client_id)
            .append_pair("redirect_uri", &redirect)
            .append_pair("state", &state)
            .append_pair("code_challenge", &challenge)
            .append_pair("code_challenge_method", "S256");
        if !registration.scope.is_empty() {
            query.append_pair("scope", &registration.scope);
        }
        if registration.google {
            query
                .append_pair("access_type", "offline")
                .append_pair("prompt", "consent");
        }
    }
    registration
        .grant
        .client
        .redirect_uris
        .push(redirect.clone());
    let pending = Pending {
        grant: registration.grant,
        user_id: actor.user.id,
        verifier,
        redirect_uri: redirect.clone(),
    };
    sqlx::query("INSERT INTO public.connection_oauth(connection_id,pending,state_hash,expires_at)
         VALUES($1,$2,$3,clock_timestamp()+interval '10 minutes')
         ON CONFLICT(connection_id) DO UPDATE SET pending=EXCLUDED.pending,state_hash=EXCLUDED.state_hash,expires_at=EXCLUDED.expires_at")
         .bind(id).bind(write(&pending,key)?).bind(hash(&state)).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Json(
        json!({"method":"redirect","authorization_url":url.as_str(),"local_script":null,"device":null,"redirect_uri":redirect}),
    ))
}

#[derive(Deserialize)]
pub(super) struct Callback {
    state: String,
    #[serde(default)]
    pub(super) code: String,
    #[serde(default)]
    pub(super) error: String,
    #[serde(default)]
    pub(super) iss: String,
}

async fn exchange(grant: &Grant, arguments: &[(&str, &str)]) -> Result<Token, ApiError> {
    let url = endpoint(&grant.token_endpoint)?;
    let resource = endpoint(&grant.server_url)?;
    let mut arguments = arguments.to_vec();
    arguments.push(("client_id", &grant.client.client_id));
    if let Some(secret) = &grant.client.client_secret {
        if grant.client.token_endpoint_auth_method != "client_secret_post" {
            return Err(incorrect("Invalid Calendar OAuth client authentication"));
        }
        arguments.push(("client_secret", secret));
    }
    let form = {
        let mut form = url::form_urlencoded::Serializer::new(String::new());
        for (name, value) in arguments {
            form.append_pair(name, value);
        }
        form.finish()
    };
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static("application/x-www-form-urlencoded"),
    );
    let response = transport::request_with_network_policy(
        Request {
            method: Method::POST,
            url: &url,
            auth: Authorization::None,
            headers,
            body: Some(form.as_bytes()),
            accept_status: &[StatusCode::BAD_REQUEST, StatusCode::UNAUTHORIZED],
            allow_redirects: false,
            icloud: false,
        },
        url.origin() == resource.origin(),
    )
    .await
    .map_err(|_| {
        ApiError::new(
            StatusCode::BAD_GATEWAY,
            "Calendar OAuth provider unavailable",
        )
    })?;
    if !response.status.is_success() || response.content.len() > 128 * 1024 {
        return Err(incorrect("Calendar OAuth exchange was refused"));
    }
    let token: Token = serde_json::from_slice(&response.content)
        .map_err(|_| incorrect("Invalid Calendar OAuth response"))?;
    if token.access_token.is_empty()
        || token.access_token.len() > 65536
        || !token.token_type.eq_ignore_ascii_case("bearer")
        || token.expires_in.is_some_and(|value| value < 0)
    {
        return Err(incorrect("Invalid Calendar OAuth credential"));
    }
    Ok(token)
}

async fn complete(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
    Json(data): Json<Callback>,
) -> Result<StatusCode, ApiError> {
    actor.require_web_session(&headers)?;
    let key = secret(&state)?;
    let invalid_state = oauth::invalid;
    if !(20..=256).contains(&data.state.len())
        || data.code.len() > 8192
        || data.error.len() > 256
        || data.iss.len() > 2048
    {
        return Err(invalid_state());
    }
    let (mut tx, global) = browser_write(&state, &actor, &headers).await?;
    let account = selected_account(&mut tx, id, &actor, global, &headers, true).await?;
    let saved = row(&mut tx, id, true).await?.ok_or_else(invalid_state)?;
    let hash = hash(&data.state);
    if !saved.expires_at.is_some_and(|expires| expires > Utc::now())
        || !saved
            .state_hash
            .as_ref()
            .is_some_and(|value| same_value(value, &hash))
    {
        return Err(invalid_state());
    }
    let stored = saved.pending.ok_or_else(invalid_state)?;
    let raw = read::<Value>(&stored, key)?;
    let config = services::connection_configuration(&mut tx, account.service_id)
        .await?
        .ok_or_else(|| administration::missing(&headers))?;
    administration::editable(&config, None, &headers)?;
    if raw["grant"]["purpose"] != "calendar" {
        return oauth::complete(
            &state,
            &actor,
            &headers,
            tx,
            account.managed.ok_or_else(oauth::invalid)?,
            raw,
            &hash,
            data,
        )
        .await;
    }
    let mut pending = read::<Pending>(&stored, key)?;
    if pending.user_id != actor.user.id || pending.grant.purpose != "calendar" {
        return Err(invalid_state());
    }
    let config = registration(
        &mut tx,
        id,
        account.agent_id,
        account.user_id,
        account.service_id,
        key,
    )
    .await?;
    let generation: String = format!("calendar:{hash}").chars().take(64).collect();
    sqlx::query("UPDATE public.connection_oauth SET pending=NULL,expires_at=NULL,state_hash=$2 WHERE connection_id=$1")
        .bind(id).bind(&generation).execute(&mut *tx).await?;
    tx.commit().await?;
    if !data.error.is_empty() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Authorization was declined",
        ));
    }
    if data.code.is_empty()
        || !same_value(&config.grant.binding, &pending.grant.binding)
        || (!data.iss.is_empty() && endpoint(&data.iss)?.to_string() != pending.grant.issuer)
    {
        return Err(invalid_state());
    }
    let token = exchange(
        &pending.grant,
        &[
            ("grant_type", "authorization_code"),
            ("code", &data.code),
            ("redirect_uri", &pending.redirect_uri),
            ("code_verifier", &pending.verifier),
        ],
    )
    .await?;
    let (mut tx, global) = browser_write(&state, &actor, &headers).await?;
    let account = selected_account(&mut tx, id, &actor, global, &headers, true).await?;
    let saved = row(&mut tx, id, true).await?.ok_or_else(invalid_state)?;
    if saved.pending.is_some()
        || !saved
            .state_hash
            .as_ref()
            .is_some_and(|value| same_value(value, &generation))
    {
        return Err(invalid_state());
    }
    let config = registration(
        &mut tx,
        id,
        account.agent_id,
        account.user_id,
        account.service_id,
        key,
    )
    .await?;
    if !same_value(&config.grant.binding, &pending.grant.binding) {
        return Err(invalid_state());
    }
    pending.grant.set_token(token);
    sqlx::query("UPDATE public.connection_oauth SET calendar_grant=$2,state_hash=NULL WHERE connection_id=$1")
        .bind(id).bind(write(&pending.grant,key)?).execute(&mut *tx).await?;
    authorization_changed(&mut tx, id).await?;
    tx.commit().await?;
    if let Some(agent) = account.agent_id {
        Box::pin(super::refresh::after_change(&state, &[agent])).await;
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn authorization_changed(db: &mut PgConnection, id: i32) -> Result<(), ApiError> {
    sqlx::query("UPDATE public.calendar_feeds SET source_revision=source_revision+1,lease_token=NULL,
       lease_expires_at=NULL,next_sync_at=NULL,sync_requested=true WHERE connection_id=$1 AND deleted_at IS NULL")
        .bind(id).execute(db).await?;
    Ok(())
}

async fn disconnect(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
    Query(selection): Query<Selection>,
) -> Result<StatusCode, ApiError> {
    let calendar = selection.is_calendar();
    actor.require_web_session(&headers)?;
    let key = secret(&state)?;
    let (mut tx, global) = browser_write(&state, &actor, &headers).await?;
    let account = selected_account(&mut tx, id, &actor, global, &headers, true).await?;
    let config = services::connection_configuration(&mut tx, account.service_id)
        .await?
        .ok_or_else(|| administration::missing(&headers))?;
    administration::editable(&config, None, &headers)?;
    if !calendar && account.managed.is_none() {
        return Err(administration::missing(&headers));
    }
    clear_authorization(&mut tx, id, calendar, Some(key)).await?;
    if calendar {
        authorization_changed(&mut tx, id).await?;
    }
    tx.commit().await?;
    if let Some(agent) = account.agent_id {
        Box::pin(super::refresh::after_change(&state, &[agent])).await;
    }
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn clear_authorization(
    db: &mut PgConnection,
    id: i32,
    calendar: bool,
    key: Option<&Encryption>,
) -> Result<(), sqlx::Error> {
    if let Some(row) = row(db, id, true).await? {
        let own = if let Some(value) = row.pending {
            let pending = key
                .and_then(|key| read::<Value>(&value, key).ok())
                .ok_or_else(|| sqlx::Error::Protocol("Invalid pending authorization".into()))?;
            (pending["grant"]["purpose"] == "calendar") == calendar
        } else {
            row.state_hash
                .is_none_or(|value| !value.starts_with(if calendar { "mcp:" } else { "calendar:" }))
        };
        sqlx::query("UPDATE public.connection_oauth SET calendar_grant=CASE WHEN $3 THEN NULL ELSE calendar_grant END,
          \"grant\"=CASE WHEN $3 THEN \"grant\" ELSE NULL END,
          pending=CASE WHEN $2 THEN NULL ELSE pending END,state_hash=CASE WHEN $2 THEN NULL ELSE state_hash END,
          expires_at=CASE WHEN $2 THEN NULL ELSE expires_at END WHERE connection_id=$1")
          .bind(id).bind(own).bind(calendar).execute(&mut *db).await?;
        sqlx::query(
            r#"DELETE FROM public.connection_oauth WHERE connection_id=$1
           AND "grant" IS NULL AND calendar_grant IS NULL AND state_hash IS NULL AND pending IS NULL"#,
        )
        .bind(id)
        .execute(db)
        .await?;
    }
    Ok(())
}

/// Resolve one active Calendar grant by an exact account binding. A refresh
/// cannot overwrite a disconnect, primary grant replacement or moved account.
pub(crate) async fn access_token_for(
    pool: &PgPool,
    id: i32,
    agent: Option<i32>,
    user: Option<i32>,
    key: &Encryption,
) -> Result<String, ApiError> {
    if agent.is_some() == user.is_some() {
        return Err(oauth::invalid());
    }
    let mut tx = pool.begin().await?;
    let service: i32 = sqlx::query_scalar(
        "SELECT service_id FROM public.connections WHERE id=$1 AND (agent_id=$2 OR user_id=$3) AND active",
    )
    .bind(id)
    .bind(agent).bind(user)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| incorrect("Calendar authorization required"))?;
    let config = registration(&mut tx, id, agent, user, service, key).await?;
    let saved = row(&mut tx, id, false)
        .await?
        .and_then(|row| row.calendar_grant)
        .ok_or_else(|| incorrect("Calendar authorization required"))?;
    let mut grant = read::<Grant>(&saved, key)?;
    if grant.purpose != "calendar" || !same_value(&config.grant.binding, &grant.binding) {
        return Err(incorrect("Calendar authorization required"));
    }
    let token = grant
        .token
        .as_ref()
        .ok_or_else(|| incorrect("Calendar authorization required"))?;
    if grant
        .token_expires_at
        .is_none_or(|at| at > Utc::now().timestamp() as f64 + 30.0)
    {
        return Ok(token.access_token.clone());
    }
    let refresh = token
        .refresh_token
        .clone()
        .ok_or_else(|| incorrect("Calendar authorization required"))?;
    // Hold the grant row, but not a Calendar feed lock, while rotating a
    // refresh token so concurrent workers cannot spend the same token twice.
    let locked = row(&mut tx, id, true)
        .await?
        .and_then(|row| row.calendar_grant)
        .ok_or_else(|| incorrect("Calendar authorization required"))?;
    if !same_value(&locked, &saved) {
        let grant = read::<Grant>(&locked, key)?;
        if same_value(&config.grant.binding, &grant.binding)
            && grant
                .token_expires_at
                .is_none_or(|at| at > Utc::now().timestamp() as f64)
        {
            return grant
                .token
                .map(|token| token.access_token)
                .ok_or_else(|| incorrect("Calendar authorization required"));
        }
        return Err(incorrect("Calendar authorization changed"));
    }
    let token = exchange(
        &grant,
        &[("grant_type", "refresh_token"), ("refresh_token", &refresh)],
    )
    .await?;
    let config = registration(&mut tx, id, agent, user, service, key).await?;
    if !same_value(&config.grant.binding, &grant.binding) {
        return Err(incorrect("Calendar authorization changed"));
    }
    grant.set_token(token);
    let result = grant
        .token
        .as_ref()
        .expect("token just stored")
        .access_token
        .clone();
    sqlx::query("UPDATE public.connection_oauth SET calendar_grant=$2 WHERE connection_id=$1")
        .bind(id)
        .bind(write(&grant, key)?)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn historical_bindings_preserve_python_json_separators_and_unicode_escaping() {
        assert_eq!(
            legacy_json(&json!([1,{"z":null,"a":"é ☀ 𝄞"}])),
            "[1, {\"a\": \"\\u00e9 \\u2600 \\ud834\\udd1e\", \"z\": null}]"
        );
    }
}
