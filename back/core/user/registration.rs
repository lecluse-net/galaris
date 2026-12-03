//! The first-account and public signup policy and transaction owner.

use std::{collections::BTreeSet, fmt, future::Future, pin::Pin};

use galaris_database::{Connection, Error, PgConnection, query, query_scalar};
use serde::Serialize;

use crate::profile::UserProfile;

/// The same transaction-scoped lock as `core.user.user_service`.
const INITIAL_REGISTRATION_LOCK: i64 = 20_042_655_670_611;
const SHARING_LOCK_NAMESPACE: i32 = 1_195_656_264;

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct RegistrationStatus {
    pub registration_open: bool,
    pub initial_admin_required: bool,
}

/// Report both flags from the same observation of whether any account exists.
/// Inactive accounts count too. The registration write must independently lock
/// and check this condition before creating the first administrator.
pub async fn status(
    connection: &mut PgConnection,
    allow_user_registration: bool,
) -> Result<RegistrationStatus, Error> {
    let initial_admin_required = query_scalar("SELECT NOT EXISTS (SELECT FROM public.users)")
        .fetch_one(connection)
        .await?;
    Ok(RegistrationStatus {
        registration_open: allow_user_registration || initial_admin_required,
        initial_admin_required,
    })
}

#[derive(Debug, PartialEq, Eq)]
pub enum PasswordProblem {
    Short,
    Long,
    Utf8Length,
    Predictable,
}

/// Mirrors the established public password validation, including the bcrypt
/// byte limit in addition to the client-visible character limits.
pub fn validate_password(password: &str) -> Result<(), PasswordProblem> {
    let characters = password.chars().count();
    if characters < 12 { return Err(PasswordProblem::Short); }
    if characters > 72 { return Err(PasswordProblem::Long); }
    if password.len() > 72 { return Err(PasswordProblem::Utf8Length); }
    if password.trim().chars().collect::<BTreeSet<_>>().len() < 4 {
        return Err(PasswordProblem::Predictable);
    }
    let lowercase = password.to_lowercase();
    let compact: String = lowercase.chars().filter(|value| value.is_alphanumeric()).collect();
    let repeated: Vec<char> = lowercase.chars().collect();
    let pattern = (1..=4).any(|period| {
        repeated.len() >= 2 * period
            && repeated.len().is_multiple_of(period)
            && repeated.iter().enumerate().all(|(index, value)| *value == repeated[index % period])
    });
    let obvious = ["password", "passw0rd", "motdepasse", "qwerty", "azerty", "letmein", "admin"]
        .iter().any(|prefix| compact.strip_prefix(*prefix).is_some_and(|tail| tail.bytes().all(|byte| byte.is_ascii_digit())));
    if pattern || obvious || (!compact.is_empty() && (
        "012345678901234567890123456789".contains(&compact) || "abcdefghijklmnopqrstuvwxyz".contains(&compact)
    )) {
        return Err(PasswordProblem::Predictable);
    }
    Ok(())
}

/// Canonical bcrypt work for a password already checked by the User policy.
/// Only the opaque hash may cross back from the CPU worker.
pub(super) async fn hash_password(password: String) -> Result<String, ()> {
    tokio::task::spawn_blocking(move || bcrypt::hash(password, bcrypt::DEFAULT_COST))
        .await.map_err(|_| ())?
        .map_err(|_| ())
}

pub struct RegistrationRequest<'a> {
    pub email: &'a str,
    pub password: &'a str,
    pub display_name: Option<&'a str>,
    pub language: Option<&'a str>,
}

pub enum RegistrationOutcome {
    Created(UserProfile),
    Closed,
    EmailRegistered,
}

#[derive(Debug)]
pub enum RegistrationError {
    Database(Error),
    InvalidPassword(PasswordProblem),
    PasswordWorker,
    MissingAdministratorRole,
}

impl fmt::Display for RegistrationError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(match self {
            Self::Database(_) => "registration database operation failed",
            Self::InvalidPassword(_) => "invalid registration password",
            Self::PasswordWorker => "registration password hashing failed",
            Self::MissingAdministratorRole => "the administrator role must exist before initial registration",
        })
    }
}

impl std::error::Error for RegistrationError {}

impl From<Error> for RegistrationError {
    fn from(error: Error) -> Self { Self::Database(error) }
}

pub type TransactionFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T, Error>> + Send + 'a>>;
pub type RegistrationProjection = for<'a> fn(&'a mut PgConnection, i32) -> TransactionFuture<'a, ()>;

/// Independent module surfaces applied on the same connection in the signup transaction.
/// The composed operations must not open, commit, or roll back a transaction.
pub struct RegistrationOperations {
    pub public_registration_enabled: for<'a> fn(&'a mut PgConnection) -> TransactionFuture<'a, bool>,
    pub assign_initial_administrator: for<'a> fn(&'a mut PgConnection, i32) -> TransactionFuture<'a, bool>,
    pub project_new_account: RegistrationProjection,
}

pub async fn create(
    connection: &mut PgConnection,
    request: RegistrationRequest<'_>,
    operations: &RegistrationOperations,
) -> Result<RegistrationOutcome, RegistrationError> {
    validate_password(request.password).map_err(RegistrationError::InvalidPassword)?;
    let mut tx = connection.begin_with("BEGIN ISOLATION LEVEL READ COMMITTED").await?;
    query("SELECT pg_advisory_xact_lock($1)").bind(INITIAL_REGISTRATION_LOCK).execute(&mut *tx).await?;
    let first: bool = query_scalar("SELECT NOT EXISTS (SELECT FROM public.users)").fetch_one(&mut *tx).await?;
    if !first && !(operations.public_registration_enabled)(&mut tx).await? {
        tx.commit().await?;
        return Ok(RegistrationOutcome::Closed);
    }
    let already_registered: bool = query_scalar("SELECT EXISTS (SELECT FROM public.users WHERE email = $1)")
        .bind(request.email).fetch_one(&mut *tx).await?;
    if already_registered {
        tx.commit().await?;
        return Ok(RegistrationOutcome::EmailRegistered);
    }
    let hashed_password = hash_password(request.password.to_owned()).await
        .map_err(|_| RegistrationError::PasswordWorker)?;
    query("SELECT pg_advisory_xact_lock($1, 0)").bind(SHARING_LOCK_NAMESPACE).execute(&mut *tx).await?;
    let user = query(
        "INSERT INTO public.users (email, display_name, language, hashed_password, is_active)
         VALUES ($1, $2, $3, $4, true) ON CONFLICT (email) DO NOTHING
         RETURNING id, email, display_name, language, is_active, invitation_pending,
           document_open_mode, document_library_mode, avatar_key::text AS avatar_key, avatar_mime_type,
           to_char(created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') AS created_at",
    ).bind(request.email).bind(request.display_name).bind(request.language).bind(hashed_password)
        .fetch_optional(&mut *tx).await?;
    let Some(user) = user else {
        tx.commit().await?;
        return Ok(RegistrationOutcome::EmailRegistered);
    };
    let user = UserProfile::from_row(user)?;
    (operations.project_new_account)(&mut tx, user.id).await?;
    if first && !(operations.assign_initial_administrator)(&mut tx, user.id).await? {
        return Err(RegistrationError::MissingAdministratorRole);
    }
    tx.commit().await?;
    Ok(RegistrationOutcome::Created(user))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_password_policy_rejects_repeated_simple_and_byte_oversized_values() {
        assert_eq!(validate_password("short"), Err(PasswordProblem::Short));
        assert_eq!(validate_password(&"a".repeat(73)), Err(PasswordProblem::Long));
        assert_eq!(validate_password(&"É".repeat(40)), Err(PasswordProblem::Utf8Length));
        for password in ["Password-12345", "abcDabcDabcD", "123456789012", "abcdefghijkl"] {
            assert_eq!(validate_password(password), Err(PasswordProblem::Predictable), "{password}");
        }
        assert_eq!(validate_password("Vague-aube-crème-173"), Ok(()));
    }
}
