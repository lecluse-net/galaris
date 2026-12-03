//! Authenticate legacy browser credentials and open a fresh session in SQLx.

use std::{fmt, time::{SystemTime, UNIX_EPOCH}};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use galaris_database::{Connection, Error, PgConnection, Postgres, Row, Transaction, query, query_scalar};
use ring::rand::{SecureRandom, SystemRandom};

use crate::{FailedLogin, mfa::{LoginCode, check_login_code}};
use crate::refresh_storage::{self, RefreshCredential, RefreshPolicy, RefreshUser};

// bcrypt cost 12 and a synthetic input never accepted as anyone's credentials.
const DUMMY_HASH: &str = "$2b$12$.AEwx1izity.w/UdnecBr.EOj9XVtGyKdNZ0U44A.y4p9Buk/aJeq";

pub struct LoginPolicy<'a> {
    pub refresh: RefreshPolicy<'a>,
    pub lockout_threshold: u32,
    pub lockout_base_seconds: u32,
    pub lockout_max_seconds: u32,
}

pub struct LoginRequest<'a> {
    pub email: &'a str,
    pub password: &'a str,
    pub otp_code: Option<&'a str>,
    pub previous_cookie: Option<&'a str>,
    pub user_agent: Option<&'a str>,
}

pub enum LoginOutcome {
    Authenticated(RefreshCredential),
    InvalidCredentials,
    Inactive,
    Locked { retry_after: u64 },
    MfaRequired,
    InvalidMfaCode,
}

#[derive(Debug)]
pub enum LoginError {
    Database(Error),
    InvalidPasswordInput,
    InvalidPasswordRecord,
    InvalidMfaRecord,
    InvalidLockoutState,
    CookieEntropy,
    PasswordWorker,
}

impl fmt::Display for LoginError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(match self {
            Self::Database(_) => "browser login database operation failed",
            Self::InvalidPasswordInput => "invalid bcrypt input length",
            Self::InvalidPasswordRecord => "invalid stored password credential",
            Self::InvalidMfaRecord => "invalid stored MFA credential",
            Self::InvalidLockoutState => "invalid account lockout state",
            Self::CookieEntropy => "could not generate browser session credentials",
            Self::PasswordWorker => "password verification worker failed",
        })
    }
}

impl std::error::Error for LoginError {}

impl From<Error> for LoginError {
    fn from(error: Error) -> Self {
        Self::Database(error)
    }
}

struct Account {
    user: RefreshUser,
    password_hash: String,
    is_active: bool,
    failed_attempts: i32,
    locked_until: Option<f64>,
    totp_enabled: bool,
    totp_secret: Option<String>,
    totp_last_counter: Option<i32>,
    recovery_hashes: Vec<String>,
}

async fn lock_account(tx: &mut Transaction<'_, Postgres>, email: &str) -> Result<Option<Account>, LoginError> {
    let row = query(
        "SELECT id, email, display_name, auth_version, hashed_password, is_active,
         failed_login_attempts, extract(epoch FROM locked_until)::double precision AS locked_until,
         totp_enabled, totp_secret_encrypted, totp_last_counter, recovery_code_hashes::text AS recovery_hashes
         FROM public.users WHERE email = $1 FOR UPDATE",
    )
    .bind(email)
    .fetch_optional(&mut **tx)
    .await?;
    row.map(|row| {
        let recovery_hashes: String = row.try_get("recovery_hashes")?;
        Ok(Account {
            user: RefreshUser {
                id: row.try_get("id")?,
                email: row.try_get("email")?,
                display_name: row.try_get("display_name")?,
                auth_version: row.try_get("auth_version")?,
            },
            password_hash: row.try_get("hashed_password")?,
            is_active: row.try_get("is_active")?,
            failed_attempts: row.try_get("failed_login_attempts")?,
            locked_until: row.try_get("locked_until")?,
            totp_enabled: row.try_get("totp_enabled")?,
            totp_secret: row.try_get("totp_secret_encrypted")?,
            totp_last_counter: row.try_get("totp_last_counter")?,
            recovery_hashes: serde_json::from_str(&recovery_hashes).map_err(|_| LoginError::InvalidMfaRecord)?,
        })
    }).transpose()
}

fn verify_password(password: &[u8], hash: &str) -> Result<bool, LoginError> {
    // Python bcrypt accepts exactly 72 bytes. Check the original length before
    // the Rust crate's normal verify path, which would otherwise truncate it.
    if password.len() > 72 {
        return Err(LoginError::InvalidPasswordInput);
    }
    bcrypt::verify(password, hash).map_err(|_| LoginError::InvalidPasswordRecord)
}

pub(super) async fn check_password(password: &str, hash: &str) -> Result<bool, LoginError> {
    if password.len() > 72 {
        return Err(LoginError::InvalidPasswordInput);
    }
    let password = password.as_bytes().to_vec();
    let hash = hash.to_owned();
    tokio::task::spawn_blocking(move || verify_password(&password, &hash)).await
        .map_err(|_| LoginError::PasswordWorker)?
}

fn failed_login(attempts: i32, policy: &LoginPolicy<'_>) -> Result<(i32, Option<f64>), LoginError> {
    let (attempts, delay) = FailedLogin {
        previous_attempts: i64::from(attempts),
        threshold: i64::from(policy.lockout_threshold),
        base_seconds: u64::from(policy.lockout_base_seconds),
        max_seconds: u64::from(policy.lockout_max_seconds),
    }.record().map_err(|_| LoginError::InvalidLockoutState)?;
    Ok((i32::try_from(attempts).map_err(|_| LoginError::InvalidLockoutState)?, delay.map(|value| value as f64)))
}

async fn record_failed_login(
    tx: &mut Transaction<'_, Postgres>, account: &Account, policy: &LoginPolicy<'_>,
) -> Result<(), LoginError> {
    let (attempts, lockout) = failed_login(account.failed_attempts, policy)?;
    query(
        "UPDATE public.users SET failed_login_attempts = $2,
           locked_until = CASE WHEN $3::double precision IS NULL THEN locked_until
                ELSE statement_timestamp() + make_interval(secs => $3) END
         WHERE id = $1",
    )
    .bind(account.user.id).bind(attempts).bind(lockout)
    .execute(&mut **tx).await?;
    Ok(())
}

enum Authentication {
    Verified(Account),
    Rejected(LoginOutcome),
}

async fn authenticate_locked<F, E>(
    tx: &mut Transaction<'_, Postgres>, request: &LoginRequest<'_>, policy: &LoginPolicy<'_>, decrypt_credential: &F,
) -> Result<Authentication, LoginError>
where
    F: Fn(&str) -> Result<String, E> + Sync,
{
    let Some(mut account) = lock_account(tx, request.email).await? else {
        check_password(request.password, DUMMY_HASH).await?;
        failed_login(0, policy)?;
        return Ok(Authentication::Rejected(LoginOutcome::InvalidCredentials));
    };
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs_f64();
    let good_password = check_password(request.password, &account.password_hash).await?;
    if let Some(until) = account.locked_until.filter(|until| *until > now) {
        return Ok(Authentication::Rejected(LoginOutcome::Locked { retry_after: ((until - now) as u64).max(1) }));
    }
    if !good_password {
        record_failed_login(tx, &account, policy).await?;
        return Ok(Authentication::Rejected(LoginOutcome::InvalidCredentials));
    }
    if !account.is_active {
        return Ok(Authentication::Rejected(LoginOutcome::Inactive));
    }
    if account.totp_enabled {
        let Some(code) = request.otp_code.filter(|code| !code.is_empty()) else {
            return Ok(Authentication::Rejected(LoginOutcome::MfaRequired));
        };
        let matched = match account.totp_secret.as_deref().filter(|secret| !secret.is_empty()) {
            Some(ciphertext) => {
                let secret = decrypt_credential(ciphertext).map_err(|_| LoginError::InvalidMfaRecord)?;
                let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
                check_login_code(
                    &secret, code, account.totp_last_counter, i64::try_from(now).unwrap_or(i64::MAX),
                    policy.refresh.signing_key(), &account.recovery_hashes,
                ).map_err(|_| LoginError::InvalidMfaRecord)?
            }
            None => None,
        };
        match matched {
            Some(LoginCode::Totp(counter)) => account.totp_last_counter = Some(counter),
            Some(LoginCode::Recovery(index)) => { account.recovery_hashes.remove(index); }
            None => {
                record_failed_login(tx, &account, policy).await?;
                return Ok(Authentication::Rejected(LoginOutcome::InvalidMfaCode));
            }
        }
    }
    let recovery_hashes = serde_json::to_string(&account.recovery_hashes).map_err(|_| LoginError::InvalidMfaRecord)?;
    query(
        "UPDATE public.users SET failed_login_attempts = 0, locked_until = NULL,
         totp_last_counter = $2, recovery_code_hashes = $3::text::json WHERE id = $1",
    )
    .bind(account.user.id).bind(account.totp_last_counter).bind(recovery_hashes)
    .execute(&mut **tx).await?;
    Ok(Authentication::Verified(account))
}

/// Authenticate against the existing account row, then replace any previous browser cookie.
/// The password/MFA commit, old-cookie revocation, and new-cookie creation retain the
/// historical order. Individual transactions never lock owners of two accounts together.
pub async fn login<F, E>(
    connection: &mut PgConnection, request: LoginRequest<'_>, policy: &LoginPolicy<'_>, decrypt_credential: F,
) -> Result<LoginOutcome, LoginError>
where
    F: Fn(&str) -> Result<String, E> + Sync + Send,
{
    let mut tx = connection.begin_with("BEGIN ISOLATION LEVEL READ COMMITTED").await?;
    let authentication = authenticate_locked(&mut tx, &request, policy, &decrypt_credential).await?;
    tx.commit().await?;
    let account = match authentication {
        Authentication::Verified(account) => account,
        Authentication::Rejected(outcome) => return Ok(outcome),
    };
    if let Some(cookie) = request.previous_cookie.filter(|cookie| !cookie.is_empty()) {
        refresh_storage::revoke(connection, cookie).await?;
    }

    let mut tx = connection.begin_with("BEGIN ISOLATION LEVEL READ COMMITTED").await?;
    // An administrative password or MFA change racing this handoff must not
    // create a fresh session from the obsolete authentication proof.
    let still_authenticated: Option<i32> = query_scalar(
        "SELECT id FROM public.users WHERE id = $1 AND email = $2 AND auth_version = $3 AND is_active
         AND hashed_password = $4 AND totp_enabled = $5 AND totp_secret_encrypted IS NOT DISTINCT FROM $6
         FOR UPDATE",
    )
    .bind(account.user.id).bind(&account.user.email).bind(account.user.auth_version)
    .bind(&account.password_hash).bind(account.totp_enabled).bind(&account.totp_secret)
    .fetch_optional(&mut *tx).await?;
    if still_authenticated.is_none() {
        tx.commit().await?;
        return Ok(LoginOutcome::InvalidCredentials);
    }
    let mut random = [0; 48];
    SystemRandom::new().fill(&mut random).map_err(|_| LoginError::CookieEntropy)?;
    let token = URL_SAFE_NO_PAD.encode(random);
    let credential = refresh_storage::create_locked(&mut tx, account.user, token, request.user_agent, &policy.refresh).await?;
    tx.commit().await?;
    Ok(LoginOutcome::Authenticated(credential))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn python_bcrypt_72_byte_credentials_do_not_accept_longer_prefix_collisions() {
        // Generated with Python pwdlib/BcryptHasher (bcrypt 5.0.0), cost 4 only for the test.
        let hash = "$2b$04$ShglcKmlHGUF0UNWC7kBKe4FGNv7V3lKj0a3q96ZgkwJL05MK2Qii";
        let exact = format!("native-long-{}", "x".repeat(60));
        assert_eq!(exact.len(), 72);
        assert!(verify_password(exact.as_bytes(), hash).unwrap());
        assert!(!verify_password(exact[..71].as_bytes(), hash).unwrap());
        assert!(matches!(verify_password(format!("{exact}y").as_bytes(), hash), Err(LoginError::InvalidPasswordInput)));
    }
}
