//! Redeem the existing email invitation under the account and sharing locks.

use std::fmt;

use galaris_database::{Connection, Error, PgConnection, query, query_scalar};

use crate::refresh::hash;
use crate::registration::{PasswordProblem, RegistrationProjection, validate_password};

pub fn valid_token(token: &str) -> bool {
    token.len() == 43
        && token.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

#[derive(Debug)]
pub enum AcceptError {
    Database(Error),
    InvalidPassword(PasswordProblem),
    PasswordWorker,
}

impl fmt::Display for AcceptError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(match self {
            Self::Database(_) => "invitation database operation failed",
            Self::InvalidPassword(_) => "invalid invitation password",
            Self::PasswordWorker => "invitation password hashing failed",
        })
    }
}

impl std::error::Error for AcceptError {}

impl From<Error> for AcceptError {
    fn from(error: Error) -> Self {
        Self::Database(error)
    }
}

const ELIGIBLE: &str = "SELECT id FROM public.users
    WHERE invitation_digest = $1 AND invitation_pending AND NOT is_active
      AND invitation_expires_at > statement_timestamp()";

/// Accept only an eligible, single-use token. The invitation and password
/// never cross a durable boundary in plaintext. The activation projection
/// shares this transaction, and no notification can precede its commit.
pub async fn accept(
    connection: &mut PgConnection,
    token: &str,
    password: &str,
    project_activation: RegistrationProjection,
) -> Result<Option<i32>, AcceptError> {
    if !valid_token(token) {
        return Ok(None);
    }
    validate_password(password).map_err(AcceptError::InvalidPassword)?;
    let digest = hash(token);
    // Unknown and expired credentials never consume a password worker.
    let eligible = query_scalar::<_, i32>(ELIGIBLE)
        .bind(&digest)
        .fetch_optional(&mut *connection)
        .await?;
    if eligible.is_none() {
        return Ok(None);
    }
    let password = password.to_owned();
    let hashed_password = tokio::task::spawn_blocking(move || bcrypt::hash(password, bcrypt::DEFAULT_COST))
        .await
        .map_err(|_| AcceptError::PasswordWorker)?
        .map_err(|_| AcceptError::PasswordWorker)?;

    let mut tx = connection.begin_with("BEGIN ISOLATION LEVEL READ COMMITTED").await?;
    // Match the account activation, invitation, and sharing writers in Python.
    query("SELECT pg_catalog.pg_advisory_xact_lock(1195656264, 0)")
        .execute(&mut *tx)
        .await?;
    let locked = format!("{ELIGIBLE} FOR UPDATE");
    let user = query_scalar::<_, i32>(&locked)
        .bind(&digest)
        .fetch_optional(&mut *tx)
        .await?;
    let Some(user) = user else {
        tx.commit().await?;
        return Ok(None);
    };
    let activated = query_scalar::<_, i32>(
        "UPDATE public.users
            SET hashed_password = $2, is_active = true, invitation_pending = false,
                invitation_digest = NULL, invitation_expires_at = NULL,
                failed_login_attempts = 0, locked_until = NULL
          WHERE id = $1 AND invitation_expires_at > statement_timestamp()
          RETURNING id",
    )
    .bind(user)
    .bind(hashed_password)
    .fetch_optional(&mut *tx)
    .await?;
    if let Some(user) = activated {
        project_activation(&mut tx, user).await?;
    }
    tx.commit().await?;
    Ok(activated)
}
