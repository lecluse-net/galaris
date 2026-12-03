//! Browser MFA enrollment and maintenance using the native login credentials.

use std::{
    fmt::Write as _,
    time::{SystemTime, UNIX_EPOCH},
};

use galaris_database::{Error, PgConnection, Postgres, Row, Transaction, query};
use ring::rand::{SecureRandom, SystemRandom};
use serde::Serialize;

use crate::{
    login::{LoginError, check_password},
    mfa::{LoginCode, check_login_code, hash_recovery_codes},
};

#[derive(Serialize)]
pub struct Status {
    enabled: bool,
    setup_pending: bool,
    recovery_codes_remaining: i32,
}

#[derive(Serialize)]
pub struct Setup {
    secret: String,
    provisioning_uri: String,
}

#[derive(Serialize)]
pub struct Confirmation {
    recovery_codes: Vec<String>,
}

pub enum Fault {
    Database(Error),
    AlreadyEnabled,
    NotConfigured,
    InvalidCode,
    InvalidPasswordOrCode,
    InvalidCredentialRecord,
    PasswordWorker,
    Entropy,
    Clock,
}

impl From<Error> for Fault {
    fn from(error: Error) -> Self {
        Self::Database(error)
    }
}

pub async fn status(db: &mut PgConnection, user: i32) -> Result<Status, Error> {
    let row = query(
        "SELECT totp_enabled AS enabled,
            (NOT totp_enabled AND coalesce(totp_secret_encrypted, '') <> '') AS setup_pending,
            json_array_length(recovery_code_hashes) AS recovery_codes_remaining
         FROM public.users WHERE id=$1 AND is_active",
    )
    .bind(user)
    .fetch_one(db)
    .await?;
    Ok(Status {
        enabled: row.try_get("enabled")?,
        setup_pending: row.try_get("setup_pending")?,
        recovery_codes_remaining: row.try_get("recovery_codes_remaining")?,
    })
}

pub struct LockedAccount {
    id: i32,
    email: String,
    enabled: bool,
    ciphertext: Option<String>,
    last_counter: Option<i32>,
    password_hash: String,
    recovery_hashes: String,
}

/// Acquire the account before any credential or family locks, as login,
/// refresh and logout do. The caller must recheck the authenticated Bearer
/// after acquiring this lock and keep its write transaction through commit.
pub async fn lock_account(
    tx: &mut Transaction<'_, Postgres>,
    user: i32,
) -> Result<Option<LockedAccount>, Error> {
    let row = query(
        "SELECT id,email,totp_enabled,totp_secret_encrypted,totp_last_counter,
                hashed_password,recovery_code_hashes::text AS recovery_hashes
         FROM public.users WHERE id=$1 AND is_active FOR UPDATE",
    )
    .bind(user)
    .fetch_optional(&mut **tx)
    .await?;
    row.map(|row| {
        Ok(LockedAccount {
            id: row.try_get("id")?,
            email: row.try_get("email")?,
            enabled: row.try_get("totp_enabled")?,
            ciphertext: row.try_get("totp_secret_encrypted")?,
            last_counter: row.try_get("totp_last_counter")?,
            password_hash: row.try_get("hashed_password")?,
            recovery_hashes: row.try_get("recovery_hashes")?,
        })
    })
    .transpose()
}

pub async fn begin(
    tx: &mut Transaction<'_, Postgres>,
    account: LockedAccount,
    issuer: &str,
    encrypt: impl FnOnce(&str) -> String,
) -> Result<Setup, Fault> {
    if account.enabled {
        return Err(Fault::AlreadyEnabled);
    }
    let mut random = [0; 20];
    SystemRandom::new()
        .fill(&mut random)
        .map_err(|_| Fault::Entropy)?;
    let secret = data_encoding::BASE32_NOPAD.encode(&random);
    query(
        "UPDATE public.users SET totp_secret_encrypted=$2, totp_enabled=false,
         totp_last_counter=NULL, recovery_code_hashes='[]'::json WHERE id=$1",
    )
    .bind(account.id)
    .bind(encrypt(&secret))
    .execute(&mut **tx)
    .await?;
    let label = quote(&account.email);
    let issuer = quote(issuer);
    let provisioning_uri = format!(
        "otpauth://totp/{issuer}:{label}?secret={secret}&issuer={issuer}&algorithm=SHA1&digits=6&period=30"
    );
    Ok(Setup {
        secret,
        provisioning_uri,
    })
}

pub async fn confirm(
    tx: &mut Transaction<'_, Postgres>,
    account: LockedAccount,
    code: &str,
    signing_key: &str,
    preserve_family: Option<&str>,
    decrypt: impl FnOnce(&str) -> Option<String>,
) -> Result<Confirmation, Fault> {
    let ciphertext = account
        .ciphertext
        .filter(|value| !value.is_empty())
        .ok_or(Fault::NotConfigured)?;
    let secret = decrypt(&ciphertext).ok_or(Fault::InvalidCredentialRecord)?;
    // Confirmation takes the same TOTP proof as Python. Recovery codes cannot
    // confirm, and the monotonic counter still rejects an already used code.
    let Some(LoginCode::Totp(counter)) = check_login_code(
        &secret,
        code,
        account.last_counter,
        timestamp()?,
        signing_key,
        &[],
    )
    .map_err(|_| Fault::InvalidCredentialRecord)?
    else {
        return Err(Fault::InvalidCode);
    };
    replace_recovery_codes(tx, account.id, Some(counter), signing_key, preserve_family).await
}

pub async fn regenerate(
    tx: &mut Transaction<'_, Postgres>,
    account: LockedAccount,
    code: &str,
    signing_key: &str,
    preserve_family: Option<&str>,
    decrypt: impl FnOnce(&str) -> Option<String>,
) -> Result<Confirmation, Fault> {
    let counter = match match_enabled_factor(&account, code, signing_key, decrypt)? {
        Some(LoginCode::Totp(counter)) => Some(counter),
        Some(LoginCode::Recovery(_)) => account.last_counter,
        None => return Err(Fault::InvalidCode),
    };
    // Both paths replace every old code. No separate consume can commit if
    // regenerating the replacement or revoking the other families fails.
    replace_recovery_codes(tx, account.id, counter, signing_key, preserve_family).await
}

pub async fn disable(
    tx: &mut Transaction<'_, Postgres>,
    account: LockedAccount,
    password: &str,
    code: &str,
    signing_key: &str,
    preserve_family: Option<&str>,
    decrypt: impl FnOnce(&str) -> Option<String>,
) -> Result<(), Fault> {
    match check_password(password, &account.password_hash).await {
        Ok(true) => {}
        Ok(false) | Err(LoginError::InvalidPasswordInput) => {
            return Err(Fault::InvalidPasswordOrCode);
        }
        Err(LoginError::PasswordWorker) => return Err(Fault::PasswordWorker),
        Err(_) => return Err(Fault::InvalidCredentialRecord),
    }
    if match_enabled_factor(&account, code, signing_key, decrypt)?.is_none() {
        return Err(Fault::InvalidPasswordOrCode);
    }
    query(
        "UPDATE public.users SET totp_enabled=false, totp_secret_encrypted=NULL,
         totp_last_counter=NULL, recovery_code_hashes='[]'::json WHERE id=$1",
    )
    .bind(account.id)
    .execute(&mut **tx)
    .await?;
    revoke_other_families(tx, account.id, preserve_family).await
}

fn match_enabled_factor(
    account: &LockedAccount,
    code: &str,
    signing_key: &str,
    decrypt: impl FnOnce(&str) -> Option<String>,
) -> Result<Option<LoginCode>, Fault> {
    let Some(ciphertext) = account
        .ciphertext
        .as_deref()
        .filter(|value| account.enabled && !value.is_empty())
    else {
        return Ok(None);
    };
    let secret = decrypt(ciphertext).ok_or(Fault::InvalidCredentialRecord)?;
    let hashes: Vec<String> = serde_json::from_str(&account.recovery_hashes)
        .map_err(|_| Fault::InvalidCredentialRecord)?;
    check_login_code(
        &secret,
        code,
        account.last_counter,
        timestamp()?,
        signing_key,
        &hashes,
    )
    .map_err(|_| Fault::InvalidCredentialRecord)
}

fn timestamp() -> Result<i64, Fault> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| Fault::Clock)?;
    i64::try_from(now.as_secs()).map_err(|_| Fault::Clock)
}

async fn replace_recovery_codes(
    tx: &mut Transaction<'_, Postgres>,
    user: i32,
    counter: Option<i32>,
    signing_key: &str,
    preserve_family: Option<&str>,
) -> Result<Confirmation, Fault> {
    let (codes, hashes) = new_recovery_codes(signing_key)?;
    let hashes = serde_json::to_string(&hashes).map_err(|_| Fault::InvalidCredentialRecord)?;
    query(
        "UPDATE public.users SET totp_enabled=true, totp_last_counter=$2,
         recovery_code_hashes=$3::text::json WHERE id=$1",
    )
    .bind(user)
    .bind(counter)
    .bind(hashes)
    .execute(&mut **tx)
    .await?;
    revoke_other_families(tx, user, preserve_family).await?;
    Ok(Confirmation {
        recovery_codes: codes,
    })
}

async fn revoke_other_families(
    tx: &mut Transaction<'_, Postgres>,
    user: i32,
    preserve_family: Option<&str>,
) -> Result<(), Fault> {
    query(
        "UPDATE public.user_refresh_sessions SET revoked_at=clock_timestamp()
         WHERE user_id=$1 AND revoked_at IS NULL AND ($2::text IS NULL OR family_id<>$2)",
    )
    .bind(user)
    .bind(preserve_family)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

fn new_recovery_codes(key: &str) -> Result<(Vec<String>, Vec<String>), Fault> {
    let random = SystemRandom::new();
    let mut normalized = Vec::with_capacity(10);
    let mut displayed = Vec::with_capacity(10);
    for _ in 0..10 {
        let mut bytes = [0; 8];
        random.fill(&mut bytes).map_err(|_| Fault::Entropy)?;
        let code = hex::encode_upper(bytes);
        if normalized.contains(&code) {
            return Err(Fault::Entropy);
        }
        displayed.push(format!(
            "{}-{}-{}-{}",
            &code[..4],
            &code[4..8],
            &code[8..12],
            &code[12..]
        ));
        normalized.push(code);
    }
    Ok((displayed, hash_recovery_codes(key, &normalized)))
}

fn quote(value: &str) -> String {
    let mut encoded = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            encoded.push(char::from(byte));
        } else {
            write!(encoded, "%{byte:02X}").expect("writing a String cannot fail");
        }
    }
    encoded
}
