use axum::{
    Json, Router,
    extract::{State, rejection::JsonRejection},
    http::{StatusCode, header},
    response::IntoResponse,
    routing::{get, post},
};
use chrono::Utc;
use data_encoding::BASE32_NOPAD;
use hmac::{Hmac, Mac};
use serde::Deserialize;
use serde_json::{Value, json};
use sha1::Sha1;
use sha2::Sha256;
use sqlx::{FromRow, PgConnection, types::Json as SqlJson};
use subtle::ConstantTimeEq;

use super::{SigningAccount, WebAccount, password, sessions};
use crate::core::{
    http::{ApiError, AppState},
    params::crypto::Encryption,
};

#[derive(FromRow)]
pub(super) struct Factor {
    pub totp_enabled: bool,
    totp_secret_encrypted: Option<String>,
    totp_last_counter: Option<i32>,
    recovery_code_hashes: SqlJson<Vec<String>>,
}

impl Factor {
    async fn status(pool: &sqlx::PgPool, user: i32) -> Result<Value, sqlx::Error> {
        let (enabled, pending, remaining): (bool, bool, i32) = sqlx::query_as(
            "SELECT totp_enabled,totp_secret_encrypted IS NOT NULL AND NOT totp_enabled,
                json_array_length(recovery_code_hashes) FROM public.users WHERE id=$1",
        )
        .bind(user)
        .fetch_one(pool)
        .await?;
        Ok(json!({"enabled":enabled,"setup_pending":pending,
            "recovery_codes_remaining":remaining}))
    }

    fn secret(&self, encryption: &Encryption) -> Result<Option<String>, ApiError> {
        self.totp_secret_encrypted
            .as_deref()
            .filter(|value| !value.is_empty())
            .map(|value| encryption.decrypt(value).map_err(|_| ApiError::internal()))
            .transpose()
    }

    pub(super) fn consume(
        &mut self,
        encryption: &Encryption,
        key: &str,
        code: &str,
    ) -> Result<bool, ApiError> {
        if !self.totp_enabled {
            return Ok(false);
        }
        let Some(secret) = self.secret(encryption)? else {
            return Ok(false);
        };
        if let Some(counter) = verify_totp(
            &secret,
            code,
            self.totp_last_counter,
            Utc::now().timestamp(),
        )? {
            self.totp_last_counter = Some(counter);
            return Ok(true);
        }
        let candidate = recovery_hash(key, code)?;
        if let Some(index) = self
            .recovery_code_hashes
            .iter()
            .position(|stored| bool::from(stored.as_bytes().ct_eq(candidate.as_bytes())))
        {
            self.recovery_code_hashes.remove(index);
            return Ok(true);
        }
        Ok(false)
    }

    pub(super) async fn save(&self, db: &mut PgConnection, user: i32) -> Result<(), sqlx::Error> {
        sqlx::query("UPDATE users SET totp_enabled=$2, totp_secret_encrypted=$3, totp_last_counter=$4, recovery_code_hashes=$5 WHERE id=$1")
            .bind(user).bind(self.totp_enabled).bind(&self.totp_secret_encrypted)
            .bind(self.totp_last_counter).bind(&self.recovery_code_hashes).execute(db).await?;
        Ok(())
    }
}

fn verify_totp(
    secret: &str,
    code: &str,
    last: Option<i32>,
    timestamp: i64,
) -> Result<Option<i32>, ApiError> {
    let code = code.trim().replace(' ', "");
    if code.len() != 6 || !code.bytes().all(|byte| byte.is_ascii_digit()) {
        return Ok(None);
    }
    let key = BASE32_NOPAD
        .decode(secret.to_ascii_uppercase().as_bytes())
        .map_err(|_| ApiError::internal())?;
    let counter = timestamp.div_euclid(30);
    for candidate in (counter - 1)..=(counter + 1) {
        let Ok(candidate) = i32::try_from(candidate) else {
            continue;
        };
        if candidate < 0 || last.is_some_and(|last| candidate <= last) {
            continue;
        }
        let mut mac = Hmac::<Sha1>::new_from_slice(&key).map_err(|_| ApiError::internal())?;
        mac.update(&(candidate as u64).to_be_bytes());
        let digest = mac.finalize().into_bytes();
        let offset = usize::from(digest[19] & 15);
        let number = u32::from_be_bytes([
            digest[offset],
            digest[offset + 1],
            digest[offset + 2],
            digest[offset + 3],
        ]) & 0x7fff_ffff;
        if bool::from(
            format!("{:06}", number % 1_000_000)
                .as_bytes()
                .ct_eq(code.as_bytes()),
        ) {
            return Ok(Some(candidate));
        }
    }
    Ok(None)
}

fn recovery_hash(key: &str, code: &str) -> Result<String, ApiError> {
    let normalized: String = code
        .to_uppercase()
        .chars()
        .filter(|ch| ch.is_alphanumeric())
        .collect();
    let mut mac =
        Hmac::<Sha256>::new_from_slice(key.as_bytes()).map_err(|_| ApiError::internal())?;
    mac.update(normalized.as_bytes());
    Ok(hex::encode(mac.finalize().into_bytes()))
}

fn new_codes(factor: &mut Factor, key: &str) -> Result<Vec<String>, ApiError> {
    let mut codes = Vec::new();
    factor.recovery_code_hashes.clear();
    for _ in 0..10 {
        let mut bytes = [0; 8];
        getrandom::fill(&mut bytes).map_err(|_| ApiError::internal())?;
        let raw = hex::encode_upper(bytes);
        let code = format!(
            "{}-{}-{}-{}",
            &raw[..4],
            &raw[4..8],
            &raw[8..12],
            &raw[12..]
        );
        factor.recovery_code_hashes.push(recovery_hash(key, &code)?);
        codes.push(code);
    }
    Ok(codes)
}

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/auth/mfa/status", get(status))
        .route("/api/auth/mfa/setup", post(setup))
        .route("/api/auth/mfa/confirm", post(confirm))
        .route("/api/auth/mfa/disable", post(disable))
        .route("/api/auth/mfa/recovery-codes", post(regenerate))
}

const FACTOR_COLUMNS: &str =
    "totp_enabled,totp_secret_encrypted,totp_last_counter,recovery_code_hashes";

fn encryption(state: &AppState) -> Result<&Encryption, ApiError> {
    state.encryption.as_deref().ok_or_else(ApiError::internal)
}

fn private_json(value: Value) -> impl IntoResponse {
    ([(header::CACHE_CONTROL, "no-store")], Json(value))
}

async fn status(
    State(state): State<AppState>,
    WebAccount(actor, _): WebAccount,
) -> Result<impl IntoResponse, ApiError> {
    Ok(private_json(Factor::status(&state.pool, actor.user.id).await?))
}

fn uri_component(value: &str) -> String {
    value
        .bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (byte as char).to_string()
            }
            _ => format!("%{byte:02X}"),
        })
        .collect()
}

async fn setup(
    State(state): State<AppState>,
    WebAccount(actor, headers): WebAccount,
) -> Result<impl IntoResponse, ApiError> {
    let mut tx = state.pool.begin().await?;
    let mut factor: Factor = actor.pin_web_row(&mut tx, &headers, FACTOR_COLUMNS, true).await?;
    if factor.totp_enabled {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "MFA is already enabled",
        ));
    }
    let mut bytes = [0; 20];
    getrandom::fill(&mut bytes).map_err(|_| ApiError::internal())?;
    let secret = BASE32_NOPAD.encode(&bytes);
    factor.totp_secret_encrypted = Some(encryption(&state)?.encrypt(&secret));
    factor.totp_last_counter = None;
    factor.recovery_code_hashes.clear();
    factor.save(&mut tx, actor.user.id).await?;
    tx.commit().await?;
    let issuer = uri_component(&std::env::var("APP_NAME").unwrap_or_else(|_| "galaris".into()));
    let label = uri_component(&actor.user.email);
    Ok(private_json(json!({"secret": secret, "provisioning_uri":
        format!("otpauth://totp/{issuer}:{label}?secret={secret}&issuer={issuer}&algorithm=SHA1&digits=6&period=30")})))
}

#[derive(Deserialize)]
struct Code {
    code: String,
}

#[derive(Deserialize)]
struct Disable {
    code: String,
    password: String,
}

fn input<T>(body: Result<Json<T>, JsonRejection>) -> Result<T, ApiError> {
    body.map(|Json(body)| body).map_err(|_| {
        ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid authentication request",
        )
    })
}

fn validate_code(code: &str) -> Result<(), ApiError> {
    match code.chars().count() {
        0..=5 => Err(ApiError::body_validation(
            "code", "string_too_short", "String should have at least 6 characters",
        )),
        6..=32 => Ok(()),
        _ => Err(ApiError::body_validation(
            "code", "string_too_long", "String should have at most 32 characters",
        )),
    }
}

fn bad_code() -> ApiError {
    ApiError::new(
        StatusCode::BAD_REQUEST,
        "Invalid or already used authentication code",
    )
}

async fn confirm(
    State(state): State<AppState>,
    account: SigningAccount,
    body: Result<Json<Code>, JsonRejection>,
) -> Result<impl IntoResponse, ApiError> {
    codes(state, account, input(body)?.code, true).await
}

async fn regenerate(
    State(state): State<AppState>,
    account: SigningAccount,
    body: Result<Json<Code>, JsonRejection>,
) -> Result<impl IntoResponse, ApiError> {
    codes(state, account, input(body)?.code, false).await
}

async fn codes(
    state: AppState,
    SigningAccount(actor, headers, key): SigningAccount,
    code: String,
    confirm: bool,
) -> Result<impl IntoResponse, ApiError> {
    validate_code(&code)?;
    let encryption = encryption(&state)?;
    let mut tx = state.pool.begin().await?;
    let mut factor: Factor = actor.pin_web_row(&mut tx, &headers, FACTOR_COLUMNS, true).await?;
    if confirm {
        let secret = factor.secret(encryption)?.ok_or_else(|| {
            ApiError::new(StatusCode::BAD_REQUEST, "MFA setup has not been started")
        })?;
        let counter = verify_totp(
            &secret,
            &code,
            factor.totp_last_counter,
            Utc::now().timestamp(),
        )?
        .ok_or_else(bad_code)?;
        factor.totp_enabled = true;
        factor.totp_last_counter = Some(counter);
    } else if !factor.consume(encryption, &key, &code)? {
        return Err(bad_code());
    }
    let codes = new_codes(&mut factor, &key)?;
    factor.save(&mut tx, actor.user.id).await?;
    sessions::revoke_other_sessions(&mut tx, actor.user.id, actor.session_family.as_deref())
        .await?;
    tx.commit().await?;
    Ok(private_json(json!({"recovery_codes": codes})))
}

#[derive(FromRow)]
struct Credentials {
    #[sqlx(flatten)]
    factor: Factor,
    hashed_password: String,
}

async fn disable(
    State(state): State<AppState>,
    SigningAccount(actor, headers, key): SigningAccount,
    body: Result<Json<Disable>, JsonRejection>,
) -> Result<StatusCode, ApiError> {
    let Disable {
        code,
        password: secret,
    } = input(body)?;
    validate_code(&code)?;
    let mut tx = state.pool.begin().await?;
    let Credentials {mut factor, hashed_password} = actor.pin_web_row(
        &mut tx,
        &headers,
        "totp_enabled,totp_secret_encrypted,totp_last_counter,recovery_code_hashes,hashed_password",
        true,
    ).await?;
    if !password::verify(&secret, &hashed_password).await?
        || !factor.consume(encryption(&state)?, &key, &code)?
    {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Invalid password or authentication code",
        ));
    }
    factor.totp_enabled = false;
    factor.totp_secret_encrypted = None;
    factor.totp_last_counter = None;
    factor.recovery_code_hashes.clear();
    factor.save(&mut tx, actor.user.id).await?;
    sessions::revoke_other_sessions(&mut tx, actor.user.id, actor.session_family.as_deref())
        .await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc_vector_and_replay_window() {
        let secret = BASE32_NOPAD.encode(b"12345678901234567890");
        assert_eq!(verify_totp(&secret, "287082", None, 59).unwrap(), Some(1));
        assert_eq!(verify_totp(&secret, "287082", Some(1), 59).unwrap(), None);
        assert_eq!(verify_totp(&secret, "287 082", None, 61).unwrap(), Some(1));
        assert_eq!(verify_totp(&secret, "287082", None, 90).unwrap(), None);
    }
}
