//! The Python bridge and Rust inference share the provider row and its encrypted credentials.

use std::time::Duration;

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::{SecondsFormat, Utc};
use reqwest::{Client, StatusCode, header};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, PgPool, Postgres, Transaction};
use url::form_urlencoded::Serializer;

use crate::{app::harness::contracts::InferenceError, core::params::crypto::Encryption};

pub(super) const CODEX_BASE: &str = "https://chatgpt.com/backend-api/codex";
pub(super) const TOKEN_URL: &str = "https://auth.openai.com/oauth/token";
pub(super) const CLIENT_ID: &str = "app_EMoamEEZ73f0CkXaXp7hrann";
const REFRESH_SKEW_SECONDS: f64 = 120.0;
const MAX_TOKEN_RESPONSE: usize = 64 * 1024;
const TOKEN_TIMEOUT: Duration = Duration::from_secs(20);

const SESSION_CREDENTIALS: &str = "SELECT p.base_url, p.oauth_credentials
    FROM public.llm_providers p LEFT JOIN public.users u ON u.id = p.user_id
    WHERE p.id = $1 AND p.catalog_code = 'openai-codex' AND p.provider_type = 'openai_codex'
      AND p.is_active AND p.deleted_at IS NULL AND p.subscription_acknowledged
      AND ((u.id = $2 AND u.is_active)
        OR ($2 IS NULL AND p.user_id IS NULL AND p.chatgpt_configured))";

pub(crate) struct CodexSession {
    access_token: String,
    account_id: Option<String>,
    revision: [u8; 32],
    scope: CredentialScope,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct CredentialScope {
    provider_id: i32,
    // Only the quota reader can request an unassigned connection.
    owner_id: Option<i32>,
}

/// In-memory binding for the bearer used by a rejected physical request.
#[derive(Clone, Copy)]
pub(crate) struct CodexCredentialBinding {
    scope: CredentialScope,
    revision: [u8; 32],
    access_fingerprint: [u8; 32],
    account_fingerprint: [u8; 32],
}

impl CodexSession {
    pub(crate) fn credential_revision(&self) -> [u8; 32] {
        self.revision
    }

    pub(crate) fn into_credentials(self) -> (String, Option<String>) {
        (self.access_token, self.account_id)
    }

    pub(crate) fn rejected_credential_binding(&self) -> Option<CodexCredentialBinding> {
        Some(CodexCredentialBinding {
            scope: self.scope,
            revision: self.revision,
            access_fingerprint: fingerprint(&self.access_token),
            account_fingerprint: fingerprint(self.account_id.as_deref()?),
        })
    }

    fn matches_account(&self, binding: CodexCredentialBinding) -> bool {
        self.scope == binding.scope
            && self
                .account_id
                .as_deref()
                .is_some_and(|account| fingerprint(account) == binding.account_fingerprint)
    }

    fn replaces_bearer(&self, binding: CodexCredentialBinding) -> bool {
        fingerprint(&self.access_token) != binding.access_fingerprint
    }
}

pub(crate) fn is_pinned_endpoint(base_url: &str) -> bool {
    base_url.trim_end_matches('/') == CODEX_BASE
}

/// Resolves current credentials without network I/O during prepared request validation.
/// Generation refreshes before use when the active provider's access token is stale.
pub(crate) async fn load_session(
    pool: &PgPool,
    client: &Client,
    encryption: &Encryption,
    provider_id: i32,
    owner_id: i32,
    refresh: bool,
) -> Result<CodexSession, InferenceError> {
    load_with_issuer(
        pool,
        client,
        encryption,
        provider_id,
        Some(owner_id),
        refresh,
        TOKEN_URL,
    )
    .await
}

pub(super) async fn load_with_issuer(
    pool: &PgPool,
    client: &Client,
    encryption: &Encryption,
    provider_id: i32,
    owner_id: Option<i32>,
    refresh: bool,
    issuer: &str,
) -> Result<CodexSession, InferenceError> {
    let scope = CredentialScope {
        provider_id,
        owner_id,
    };
    let stored = assert_session_credentials(
        sqlx::query_as(SESSION_CREDENTIALS)
            .bind(provider_id)
            .bind(owner_id)
            .fetch_optional(pool)
            .await
            .map_err(storage_error)?,
    )?;
    let credentials = decode_credentials(encryption, &stored)?;
    if !refresh || credentials_are_fresh(&credentials, now_seconds()) {
        return session(&credentials, &stored, scope);
    }

    // Both backends lock this exact row before sending a rotating refresh token.
    let mut transaction = pool.begin().await.map_err(storage_error)?;
    let stored = locked_credentials(&mut transaction, provider_id, owner_id).await?;
    let credentials = decode_credentials(encryption, &stored)?;
    if credentials_are_fresh(&credentials, now_seconds()) {
        transaction.commit().await.map_err(storage_error)?;
        return session(&credentials, &stored, scope);
    }
    refresh_locked(
        transaction,
        client,
        issuer,
        encryption,
        scope,
        &credentials,
        None,
    )
    .await
}

/// Renews the bearer rejected by a confirmed Codex generation 401.
/// The caller closes the first call and separately authorizes any new generation.
pub(crate) async fn refresh_after_rejection(
    pool: &PgPool,
    client: &Client,
    encryption: &Encryption,
    rejected: CodexCredentialBinding,
) -> Result<CodexSession, InferenceError> {
    refresh_rejected_with_issuer(pool, client, encryption, rejected, TOKEN_URL).await
}

async fn refresh_rejected_with_issuer(
    pool: &PgPool,
    client: &Client,
    encryption: &Encryption,
    rejected: CodexCredentialBinding,
    issuer: &str,
) -> Result<CodexSession, InferenceError> {
    let scope = rejected.scope;
    let mut transaction = pool.begin().await.map_err(storage_error)?;
    let stored = locked_credentials(&mut transaction, scope.provider_id, scope.owner_id).await?;
    let credentials = decode_credentials(encryption, &stored)?;
    let current = session(&credentials, &stored, scope)?;
    if !current.matches_account(rejected) {
        return Err(InferenceError::Forbidden);
    }
    if current.revision != rejected.revision {
        // Another worker may already have rotated this account's credentials.
        // A reconnect or rewrite cannot hand this request the same rejected bearer.
        if !current.replaces_bearer(rejected) || !credentials_are_fresh(&credentials, now_seconds())
        {
            return Err(InferenceError::Unavailable(
                "ChatGPT credentials changed after the request",
            ));
        }
        transaction.commit().await.map_err(storage_error)?;
        return Ok(current);
    }
    refresh_locked(
        transaction,
        client,
        issuer,
        encryption,
        scope,
        &credentials,
        Some(rejected),
    )
    .await
}

async fn refresh_locked(
    mut transaction: Transaction<'_, Postgres>,
    client: &Client,
    issuer: &str,
    encryption: &Encryption,
    scope: CredentialScope,
    credentials: &Value,
    rejected: Option<CodexCredentialBinding>,
) -> Result<CodexSession, InferenceError> {
    let refresh_token = text(credentials, "refresh_token").ok_or(InferenceError::Unavailable(
        "Connect your ChatGPT account again",
    ))?;
    let refreshed = match refresh_credentials(client, issuer, refresh_token).await {
        Ok(credentials) => credentials,
        Err(RefreshFailure::Rejected) => {
            write_credentials(&mut transaction, scope.provider_id, None).await?;
            transaction.commit().await.map_err(storage_error)?;
            return Err(InferenceError::Unavailable(
                "Connect your ChatGPT account again",
            ));
        }
        Err(RefreshFailure::Unavailable) => {
            return Err(InferenceError::Unavailable(
                "ChatGPT authentication is unavailable",
            ));
        }
    };
    let encrypted = encryption.encrypt(&refreshed.to_string());
    let session = session(&refreshed, &encrypted, scope)?;
    if rejected.is_some_and(|binding| !session.matches_account(binding)) {
        return Err(InferenceError::Forbidden);
    }
    write_credentials(&mut transaction, scope.provider_id, Some(&encrypted)).await?;
    transaction.commit().await.map_err(storage_error)?;
    if rejected.is_some_and(|binding| {
        !session.replaces_bearer(binding) || !credentials_are_fresh(&refreshed, now_seconds())
    }) {
        return Err(InferenceError::Unavailable(
            "ChatGPT did not issue a fresh access token",
        ));
    }
    Ok(session)
}

/// Re-check an admitted generation snapshot using the physical call's provider lock.
pub(crate) async fn current_credential_revision(
    connection: &mut PgConnection,
    provider_id: i32,
    owner_id: i32,
) -> Result<[u8; 32], InferenceError> {
    session_revision(connection, provider_id, Some(owner_id)).await
}

pub(super) async fn session_revision(
    connection: &mut PgConnection,
    provider_id: i32,
    owner_id: Option<i32>,
) -> Result<[u8; 32], InferenceError> {
    let stored = assert_session_credentials(
        sqlx::query_as(SESSION_CREDENTIALS)
            .bind(provider_id)
            .bind(owner_id)
            .fetch_optional(connection)
            .await
            .map_err(storage_error)?,
    )?;
    Ok(fingerprint(&stored))
}

async fn locked_credentials(
    connection: &mut PgConnection,
    provider_id: i32,
    owner_id: Option<i32>,
) -> Result<String, InferenceError> {
    let query = format!("{SESSION_CREDENTIALS} FOR UPDATE OF p");
    let row = sqlx::query_as(&query)
        .bind(provider_id)
        .bind(owner_id)
        .fetch_optional(connection)
        .await
        .map_err(storage_error)?;
    assert_session_credentials(row)
}

fn assert_session_credentials(
    row: Option<(String, Option<String>)>,
) -> Result<String, InferenceError> {
    let (base_url, stored) = row.ok_or(InferenceError::Forbidden)?;
    if !is_pinned_endpoint(&base_url) {
        return Err(InferenceError::Unavailable(
            "Invalid managed ChatGPT endpoint",
        ));
    }
    stored
        .filter(|stored| !stored.is_empty())
        .ok_or(InferenceError::Unavailable(
            "Connect your ChatGPT account again",
        ))
}

async fn write_credentials(
    connection: &mut PgConnection,
    provider_id: i32,
    credential: Option<&str>,
) -> Result<(), InferenceError> {
    sqlx::query(
        "UPDATE public.llm_providers SET oauth_credentials=$2, updated_at=clock_timestamp() WHERE id=$1",
    )
    .bind(provider_id)
    .bind(credential)
    .execute(connection)
    .await
    .map(|_| ())
    .map_err(storage_error)
}

fn decode_credentials(encryption: &Encryption, stored: &str) -> Result<Value, InferenceError> {
    let invalid = InferenceError::Unavailable("The ChatGPT credentials could not be decoded");
    // Older versions accepted a JSON credential before its first encrypted refresh.
    let decoded;
    let raw = if stored.trim_start().starts_with('{') {
        stored
    } else {
        decoded = encryption.decrypt(stored).map_err(|_| invalid)?;
        &decoded
    };
    serde_json::from_str::<Value>(raw)
        .ok()
        .filter(Value::is_object)
        .ok_or(invalid)
}

/// A session may have been refreshed between snapshot and publication.
/// A replacement without a verifiable account is not a match.
pub(crate) fn same_account(encryption: &Encryption, first: &str, second: &str) -> bool {
    let account = |stored: &str| {
        let credentials = decode_credentials(encryption, stored).ok()?;
        let claims = jwt_claims(text(&credentials, "access_token")?)?;
        account_id(Some(&claims)).map(fingerprint)
    };
    account(first).is_some_and(|id| Some(id) == account(second))
}

fn fingerprint(value: &str) -> [u8; 32] {
    Sha256::digest(value.as_bytes()).into()
}

fn session(
    credentials: &Value,
    stored: &str,
    scope: CredentialScope,
) -> Result<CodexSession, InferenceError> {
    let access_token = text(&credentials, "access_token").ok_or(InferenceError::Unavailable(
        "Connect your ChatGPT account again",
    ))?;
    let claims = jwt_claims(access_token);
    let account_id = account_id(claims.as_ref()).map(str::to_owned);
    // Reject malformed credentials before constructing an HTTP request with them.
    if header::HeaderValue::from_str(access_token).is_err()
        || account_id
            .as_deref()
            .is_some_and(|id| header::HeaderValue::from_str(id).is_err())
    {
        return Err(InferenceError::Unavailable(
            "The ChatGPT credentials are invalid",
        ));
    }
    Ok(CodexSession {
        access_token: access_token.to_owned(),
        account_id,
        revision: fingerprint(stored),
        scope,
    })
}

fn credentials_are_fresh(credentials: &Value, now: f64) -> bool {
    let Some(token) = text(credentials, "access_token") else {
        return false;
    };
    let expires = credentials
        .get("expires_at")
        .and_then(Value::as_f64)
        .or_else(|| jwt_claims(token)?.get("exp")?.as_f64());
    expires.is_none_or(|expires| expires > now + REFRESH_SKEW_SECONDS)
}

pub(super) fn jwt_claims(token: &str) -> Option<Value> {
    let body = token.split('.').nth(1)?.trim_end_matches('=');
    let decoded = URL_SAFE_NO_PAD.decode(body).ok()?;
    serde_json::from_slice::<Value>(&decoded)
        .ok()
        .filter(Value::is_object)
}

fn account_id(claims: Option<&Value>) -> Option<&str> {
    text(
        claims?.get("https://api.openai.com/auth")?,
        "chatgpt_account_id",
    )
}

fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value
        .get(key)?
        .as_str()
        .map(str::trim)
        .filter(|text| !text.is_empty())
}

fn now_seconds() -> f64 {
    Utc::now().timestamp_millis() as f64 / 1000.0
}

enum RefreshFailure {
    Rejected,
    Unavailable,
}

async fn refresh_credentials(
    client: &Client,
    issuer: &str,
    refresh_token: &str,
) -> Result<Value, RefreshFailure> {
    let body = Serializer::new(String::new())
        .append_pair("grant_type", "refresh_token")
        .append_pair("refresh_token", refresh_token)
        .append_pair("client_id", CLIENT_ID)
        .finish();
    let mut response = client
        .post(issuer)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .header(header::ACCEPT, "application/json")
        .header(header::USER_AGENT, "galaris/1.0")
        .timeout(TOKEN_TIMEOUT)
        .body(body)
        .send()
        .await
        .map_err(|_| RefreshFailure::Unavailable)?;
    match response.status() {
        StatusCode::OK => {}
        StatusCode::BAD_REQUEST | StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
            return Err(RefreshFailure::Rejected);
        }
        _ => return Err(RefreshFailure::Unavailable),
    }
    let mut raw = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| RefreshFailure::Unavailable)?
    {
        if chunk.len() > MAX_TOKEN_RESPONSE - raw.len() {
            return Err(RefreshFailure::Unavailable);
        }
        raw.extend_from_slice(&chunk);
    }
    let payload: Value = serde_json::from_slice(&raw).map_err(|_| RefreshFailure::Unavailable)?;
    let access_token = text(&payload, "access_token").ok_or(RefreshFailure::Unavailable)?;
    if header::HeaderValue::from_str(access_token).is_err() {
        return Err(RefreshFailure::Unavailable);
    }
    let claims = jwt_claims(access_token);
    let account_id = account_id(claims.as_ref());
    if account_id.is_some_and(|id| header::HeaderValue::from_str(id).is_err()) {
        return Err(RefreshFailure::Unavailable);
    }
    let expires_at = claims
        .as_ref()
        .and_then(|claims| claims.get("exp"))
        .and_then(Value::as_f64)
        .or_else(|| {
            payload
                .get("expires_in")
                .and_then(Value::as_f64)
                .map(|seconds| now_seconds() + seconds)
        });
    Ok(json!({
        "access_token": access_token,
        "refresh_token": text(&payload, "refresh_token").unwrap_or(refresh_token),
        "expires_at": expires_at,
        "account_id": account_id,
        "last_refresh": Utc::now().to_rfc3339_opts(SecondsFormat::AutoSi, true),
        "source": "device-code",
    }))
}

fn storage_error(error: sqlx::Error) -> InferenceError {
    let code = error
        .as_database_error()
        .and_then(|database| database.code());
    tracing::error!(?code, "Codex credential storage operation failed");
    InferenceError::Storage
}

#[cfg(test)]
mod tests;
