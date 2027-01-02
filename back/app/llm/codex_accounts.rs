//! Credential storage for the Codex bridge. The caller owns the transaction
//! through each device exchange or refresh. Never retain a credential here.
use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::{PgConnection, PgPool};
use crate::core::{events::Reply, crypto::Encryption, http::{ApiError, AppState}, user::Actor};
use axum::http::HeaderMap;
use serde::Deserialize;

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub(crate) struct DeviceStart {
    pub on_behalf_of: Option<i32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DevicePoll {
    pub device_auth_id: String,
    pub user_code: String,
    pub on_behalf_of: Option<i32>,
}


type DeviceCall<T> = for<'a> fn(&'a AppState, i32, &'a Actor, &'a HeaderMap, T) -> Reply<'a, Result<Value, ApiError>>;

pub(crate) struct DeviceAdapter {
    pub same_account: fn(&Encryption, &str, &str) -> bool,
    pub start: DeviceCall<Option<i32>>,
    pub poll: DeviceCall<DevicePoll>,
    #[cfg(test)]
    pub local_issuer: fn(std::net::SocketAddr, axum::extract::Request, axum::middleware::Next) -> Reply<'static, axum::response::Response>,
}

pub(crate) static DEVICE: std::sync::OnceLock<DeviceAdapter> = std::sync::OnceLock::new();
pub(super) fn device() -> &'static DeviceAdapter {
    #[cfg(test)]
    crate::bind_domain_adapters();
    DEVICE.get().expect("device adapter bound at startup")
}

#[cfg(test)]
pub(crate) static FIXTURE_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[derive(sqlx::FromRow, PartialEq)]
pub(crate) struct Account {
    user_id: Option<i32>,
    updated_at: Option<DateTime<Utc>>,
    pub(crate) oauth_device_challenge: Option<Value>,
}

/// Recheck the account and its delegation both before and after the network
/// exchange. The challenge and timestamp fence a superseded device request.
pub(crate) async fn lock_device(
    db: &mut PgConnection,
    id: i32,
    endpoint: &str,
    owner: Option<i32>,
    user: i32,
    editor: bool,
) -> Result<Option<Account>, sqlx::Error> {
    sqlx::query_as(
        "SELECT user_id, updated_at, oauth_device_challenge FROM public.llm_providers p
         WHERE id=$1 AND catalog_code=$6 AND provider_type=$7
           AND rtrim(base_url,'/')=$2 AND deleted_at IS NULL
           AND (user_id IS NULL OR EXISTS (SELECT FROM users WHERE id=p.user_id AND is_active))
           AND (($3::integer IS NULL AND subscription_acknowledged AND
                ((user_id=$4 AND is_active) OR (user_id IS NULL AND chatgpt_configured AND $5)))
              OR ($5 AND user_id=$3 AND (chatgpt_configured OR is_active OR subscription_acknowledged
                     OR NULLIF(oauth_credentials,'') IS NOT NULL)))
         FOR UPDATE",
    )
    .bind(id)
    .bind(endpoint)
    .bind(owner)
    .bind(user)
    .bind(editor)
    .bind(crate::modules::SUBSCRIPTION.code)
    .bind(crate::modules::SUBSCRIPTION.provider_type)
    .fetch_optional(db)
    .await
}

pub(crate) async fn challenge(
    db: &mut PgConnection,
    id: i32,
    challenge: &Value,
    actor: i32,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE public.llm_providers SET oauth_device_challenge=$2,
            updated_at=clock_timestamp(),updated_by=$3 WHERE id=$1",
    )
    .bind(id)
    .bind(challenge)
    .bind(actor)
    .execute(db)
    .await?;
    Ok(())
}

pub(crate) async fn connect(
    db: &mut PgConnection,
    id: i32,
    encoded: &str,
    actor: i32,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE public.llm_providers SET oauth_credentials=$2, oauth_device_challenge=NULL,
            subscription_acknowledged=true, is_active=true, updated_at=clock_timestamp(),
            updated_by=$3 WHERE id=$1",
    )
    .bind(id)
    .bind(encoded)
    .bind(actor)
    .execute(db)
    .await?;
    Ok(())
}

pub(super) enum Disconnection {
    Hidden,
    Unsupported,
    WrongOwner,
    Revoked,
}

/// Determine ownership and revoke from the same locked row. The editor can
/// manage a staging connection but cannot disconnect another user's account.
pub(super) async fn disconnect(
    db: &mut PgConnection,
    id: i32,
    actor: i32,
    editor: bool,
) -> Result<Disconnection, sqlx::Error> {
    let result = sqlx::query_as::<_, (bool, bool, bool)>(
        "WITH account AS MATERIALIZED (
            SELECT id,catalog_code IS NOT DISTINCT FROM $4 AS codex,
                   user_id, user_id IS NULL AND chatgpt_configured AS staging
            FROM public.llm_providers WHERE id=$1 AND deleted_at IS NULL FOR UPDATE
         ), revoked AS (
            UPDATE public.llm_providers p SET oauth_credentials=NULL,oauth_device_challenge=NULL,
                updated_at=clock_timestamp(),updated_by=$2
            FROM account a WHERE p.id=a.id AND a.codex AND (a.user_id=$2 OR (a.staging AND $3))
            RETURNING p.id
         )
         SELECT codex,staging,EXISTS(SELECT FROM revoked) FROM account",
    )
    .bind(id)
    .bind(actor)
    .bind(editor)
    .bind(crate::modules::SUBSCRIPTION.code)
    .fetch_optional(db)
    .await?;
    Ok(match result {
        Some((_, _, true)) => Disconnection::Revoked,
        Some((false, _, _)) if editor => Disconnection::Unsupported,
        Some((true, false, _)) => Disconnection::WrongOwner,
        _ => Disconnection::Hidden,
    })
}

const SESSION: &str = "SELECT p.base_url, p.oauth_credentials
    FROM public.llm_providers p LEFT JOIN public.users u ON u.id = p.user_id
    WHERE p.id = $1 AND p.catalog_code = $3 AND p.provider_type = $4
      AND p.is_active AND p.deleted_at IS NULL AND p.subscription_acknowledged
      AND ((u.id = $2 AND u.is_active)
        OR ($2 IS NULL AND p.user_id IS NULL AND p.chatgpt_configured))";

pub(crate) async fn credentials(
    pool: &PgPool,
    provider_id: i32,
    owner_id: Option<i32>,
) -> Result<Option<(String, Option<String>)>, sqlx::Error> {
    let mut db = pool.acquire().await?;
    credentials_in(&mut db, provider_id, owner_id).await
}

pub(crate) async fn credentials_in(
    db: &mut PgConnection,
    provider_id: i32,
    owner_id: Option<i32>,
) -> Result<Option<(String, Option<String>)>, sqlx::Error> {
    sqlx::query_as(SESSION)
        .bind(provider_id)
        .bind(owner_id)
        .bind(crate::modules::SUBSCRIPTION.code)
        .bind(crate::modules::SUBSCRIPTION.provider_type)
        .fetch_optional(db)
        .await
}

pub(crate) async fn lock_credentials(
    db: &mut PgConnection,
    provider_id: i32,
    owner_id: Option<i32>,
) -> Result<Option<(String, Option<String>)>, sqlx::Error> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!("{SESSION} FOR UPDATE OF p")))
        .bind(provider_id)
        .bind(owner_id)
        .bind(crate::modules::SUBSCRIPTION.code)
        .bind(crate::modules::SUBSCRIPTION.provider_type)
        .fetch_optional(db)
        .await
}

pub(crate) async fn write_credentials(
    db: &mut PgConnection,
    provider_id: i32,
    credential: Option<&str>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE public.llm_providers SET oauth_credentials=$2,
            updated_at=clock_timestamp() WHERE id=$1",
    )
    .bind(provider_id)
    .bind(credential)
    .execute(db)
    .await?;
    Ok(())
}
