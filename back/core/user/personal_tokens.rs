//! Account-scoped personal API credentials. Bearer verification remains in access.

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use galaris_database::{
    Error, PgConnection, PgRow, Postgres, Row, Transaction, query, query_scalar,
};
use ring::rand::{SecureRandom, SystemRandom};
use serde::Serialize;

use crate::refresh::hash;

const FIELDS: &str = "id, user_id, label, enabled,
    to_char(created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') AS created_at";
const UNAVAILABLE: &str = "ut_***...***";

/// Safe projection or the explicit, one-time issuance response. An encrypted
/// storage row and a token hash never have a serializable representation.
#[derive(Serialize)]
pub struct TokenResponse {
    id: i32,
    user_id: i32,
    label: Option<String>,
    enabled: bool,
    created_at: String,
    token: String,
}

impl TokenResponse {
    fn from_row(row: &PgRow, token: String) -> Result<Self, Error> {
        let value: String = row.try_get("created_at")?;
        let created_at = value
            .strip_suffix(".000000Z")
            .map(|seconds| format!("{seconds}Z"))
            .unwrap_or(value);
        Ok(Self {
            id: row.try_get("id")?,
            user_id: row.try_get("user_id")?,
            label: row.try_get("label")?,
            enabled: row.try_get("enabled")?,
            created_at,
            token,
        })
    }
}

fn masked(
    row: &PgRow,
    decrypt: impl FnOnce(&str) -> Option<String>,
) -> Result<TokenResponse, Error> {
    let encrypted: &str = row.try_get("token_encrypted")?;
    let token = match decrypt(encrypted) {
        Some(plaintext) if plaintext.chars().count() > 20 => {
            let prefix: String = plaintext.chars().take(8).collect();
            let suffix: String = plaintext
                .chars()
                .skip(plaintext.chars().count() - 8)
                .collect();
            format!("{prefix}...{suffix}")
        }
        // Generated Personal tokens are always much longer. Do not disclose a
        // malformed or unusually short historical credential in its entirety.
        _ => UNAVAILABLE.into(),
    };
    TokenResponse::from_row(row, token)
}

pub async fn list(
    connection: &mut PgConnection,
    user_id: i32,
    decrypt: impl Fn(&str) -> Option<String>,
) -> Result<Vec<TokenResponse>, Error> {
    let sql = format!(
        "SELECT {FIELDS}, token_encrypted FROM public.user_tokens WHERE user_id = $1 ORDER BY created_at DESC"
    );
    let rows = query(&sql).bind(user_id).fetch_all(connection).await?;
    rows.iter().map(|row| masked(row, &decrypt)).collect()
}

/// Snapshot the label of the token which the caller already verified and
/// locked. The attribution surface needs neither the token nor its hash.
pub async fn label_for_bound_token(
    connection: &mut PgConnection,
    user_id: i32,
    credential: &crate::access::BoundCredential,
) -> Result<Option<String>, Error> {
    let crate::access::BoundCredential::PersonalToken { token_id } = credential else {
        return Ok(None);
    };
    query_scalar("SELECT coalesce(label, '') FROM public.user_tokens WHERE user_id = $1 AND id = $2 AND enabled")
        .bind(user_id)
        .bind(token_id)
        .fetch_optional(connection)
        .await
}

/// Serialize writes against password reset, account changes and session
/// revocation. The adapter rechecks the Web bearer after obtaining this lock.
pub async fn lock_owner(tx: &mut Transaction<'_, Postgres>, user_id: i32) -> Result<bool, Error> {
    query_scalar::<_, i32>("SELECT id FROM public.users WHERE id = $1 FOR SHARE")
        .bind(user_id)
        .fetch_optional(&mut **tx)
        .await
        .map(|owner| owner.is_some())
}

pub async fn create(
    tx: &mut Transaction<'_, Postgres>,
    user_id: i32,
    label: Option<&str>,
    enabled: bool,
    encrypt: impl FnOnce(&str) -> String,
) -> Result<TokenResponse, Error> {
    let mut random = [0_u8; 48];
    SystemRandom::new()
        .fill(&mut random)
        .map_err(|_| Error::Protocol("could not generate personal API credential".into()))?;
    let secret = format!("ut_{}", URL_SAFE_NO_PAD.encode(random));
    let sql = format!(
        "INSERT INTO public.user_tokens (user_id, label, token_encrypted, token_hash, enabled)
        VALUES ($1, $2, $3, $4, $5) RETURNING {FIELDS}"
    );
    let row = query(&sql)
        .bind(user_id)
        .bind(label)
        .bind(encrypt(&secret))
        .bind(hash(&secret))
        .bind(enabled)
        .fetch_one(&mut **tx)
        .await?;
    TokenResponse::from_row(&row, secret)
}

pub async fn update(
    tx: &mut Transaction<'_, Postgres>,
    user_id: i32,
    token_id: i32,
    label: Option<&str>,
    enabled: Option<bool>,
    decrypt: impl FnOnce(&str) -> Option<String>,
) -> Result<Option<TokenResponse>, Error> {
    // Missing and explicit null remain no-ops, as in UserTokenUpdate.
    if label.is_none() && enabled.is_none() {
        let sql = format!(
            "SELECT {FIELDS}, token_encrypted FROM public.user_tokens WHERE user_id = $1 AND id = $2"
        );
        let row = query(&sql)
            .bind(user_id)
            .bind(token_id)
            .fetch_optional(&mut **tx)
            .await?;
        return row.map(|row| masked(&row, decrypt)).transpose();
    }
    let sql = format!(
        "UPDATE public.user_tokens SET label = coalesce($3, label), enabled = coalesce($4, enabled)
        WHERE user_id = $1 AND id = $2 RETURNING {FIELDS}, token_encrypted"
    );
    let row = query(&sql)
        .bind(user_id)
        .bind(token_id)
        .bind(label)
        .bind(enabled)
        .fetch_optional(&mut **tx)
        .await?;
    row.map(|row| masked(&row, decrypt)).transpose()
}

pub async fn revoke(
    tx: &mut Transaction<'_, Postgres>,
    user_id: i32,
    token_id: i32,
) -> Result<bool, Error> {
    query("DELETE FROM public.user_tokens WHERE user_id = $1 AND id = $2")
        .bind(user_id)
        .bind(token_id)
        .execute(&mut **tx)
        .await
        .map(|result| result.rows_affected() != 0)
}
