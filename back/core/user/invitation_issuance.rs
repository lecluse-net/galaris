//! Rotate a pending account's invitation before the external mail handoff.
//! This is an ownership boundary, not a platform SMTP transport.

use std::{fmt, future::Future, pin::Pin};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use galaris_database::{Error, PgPool, Postgres, Row, Transaction, query};
use ring::rand::{SecureRandom, SystemRandom};

use crate::refresh::hash;

/// This value only exists inside the trusted delivery callback. It is not
/// cloneable, serializable, or debuggable, and is never part of the outcome.
pub struct CommittedInvitation {
    recipient: String,
    language: Option<String>,
    fragment: String,
}

impl CommittedInvitation {
    pub fn recipient(&self) -> &str {
        &self.recipient
    }

    pub fn preferred_language(&self) -> Option<&str> {
        self.language.as_deref()
    }

    /// Append to the fragment of the validated installation's invitation
    /// page. Never interpolate in the path, query, HTTP output, or logs.
    pub fn fragment(&self) -> &str {
        &self.fragment
    }
}

/// A relay has not positively acknowledged submission. This says nothing
/// about whether it accepted some or all of the message. Do not retry here.
#[derive(Debug)]
pub struct DeliveryNotConfirmed;

#[derive(Debug, Eq, PartialEq)]
pub enum Outcome<Denial> {
    Refused(Denial),
    MissingAccount,
    NotPending,
    Delivered,
    DeliveryNotConfirmed,
}

/// No raw SQL error, account details, message, or credentials may propagate
/// out of the owner. SQLSTATE remains useful for operator diagnostics.
#[derive(Debug)]
pub enum IssueError {
    Database {
        stage: &'static str,
        sqlstate: Option<String>,
    },
    Entropy,
}

impl IssueError {
    fn database(stage: &'static str, error: Error) -> Self {
        let sqlstate = error.as_database_error().and_then(|error| {
            error
                .code()
                .filter(|code| {
                    code.len() == 5
                        && code
                            .bytes()
                            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
                })
                .map(|code| code.into_owned())
        });
        Self::Database { stage, sqlstate }
    }
}

impl fmt::Display for IssueError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Database {
                stage,
                sqlstate: Some(code),
            } => write!(
                out,
                "invitation issuance database failure at {stage} (SQLSTATE {code})"
            ),
            Self::Database {
                stage,
                sqlstate: None,
            } => write!(out, "invitation issuance database failure at {stage}"),
            Self::Entropy => out.write_str("invitation issuance could not draw randomness"),
        }
    }
}

impl std::error::Error for IssueError {}

pub type Authorization<'a, Denial> =
    Pin<Box<dyn Future<Output = Result<Result<(), Denial>, Error>> + Send + 'a>>;

/// Rotate the invitation for an existing pending account. The caller has
/// already validated a supported delivery profile and installation URL.
/// The authorization callback revalidates the credential and locks the
/// current grants under the ordered account locks. It runs before revealing
/// the target's existence or eligibility, including on rejected requests.
///
/// The owner commits before making the plaintext token available to the
/// delivery callback. Its database slot and locks are released at that
/// point. Even an uncertain relay response leaves the newest digest intact,
/// as a delivered email must remain redeemable until the next rotation.
pub async fn issue<Denial, Authorize, Deliver, Delivery>(
    pool: &PgPool,
    actor: i32,
    target: i32,
    authorize_after_lock: Authorize,
    deliver: Deliver,
) -> Result<Outcome<Denial>, IssueError>
where
    Authorize:
        for<'a> FnOnce(&'a mut Transaction<'static, Postgres>, i32) -> Authorization<'a, Denial>,
    Deliver: FnOnce(CommittedInvitation) -> Delivery,
    Delivery: Future<Output = Result<(), DeliveryNotConfirmed>>,
{
    let mut tx = pool
        .begin()
        .await
        .map_err(|error| IssueError::database("begin", error))?;
    query("SET TRANSACTION ISOLATION LEVEL READ COMMITTED")
        .execute(&mut *tx)
        .await
        .map_err(|error| IssueError::database("set isolation", error))?;
    // Same ID order as account administration. An actor row must not be
    // held while waiting out of order for another account writer.
    query("SELECT id FROM public.users WHERE id=$1 OR id=$2 ORDER BY id FOR NO KEY UPDATE")
        .bind(actor)
        .bind(target)
        .fetch_all(&mut *tx)
        .await
        .map_err(|error| IssueError::database("lock accounts", error))?;
    if let Err(denial) = authorize_after_lock(&mut tx, actor)
        .await
        .map_err(|error| IssueError::database("revalidate authority", error))?
    {
        tx.rollback()
            .await
            .map_err(|error| IssueError::database("roll back refusal", error))?;
        return Ok(Outcome::Refused(denial));
    }
    let account = query(
        "SELECT email, language, invitation_pending AND NOT is_active AS pending
         FROM public.users WHERE id=$1",
    )
    .bind(target)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|error| IssueError::database("read target", error))?;
    let Some(account) = account else {
        tx.rollback()
            .await
            .map_err(|error| IssueError::database("release missing target", error))?;
        return Ok(Outcome::MissingAccount);
    };
    if !account
        .try_get::<bool, _>("pending")
        .map_err(|error| IssueError::database("decode eligibility", error))?
    {
        tx.rollback()
            .await
            .map_err(|error| IssueError::database("release ineligible target", error))?;
        return Ok(Outcome::NotPending);
    }
    let mut bytes = [0; 32];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| IssueError::Entropy)?;
    let invitation = CommittedInvitation {
        recipient: account
            .try_get("email")
            .map_err(|error| IssueError::database("decode recipient", error))?,
        language: account
            .try_get("language")
            .map_err(|error| IssueError::database("decode language", error))?,
        fragment: URL_SAFE_NO_PAD.encode(bytes),
    };
    query(
        "UPDATE public.users SET invitation_digest=$2,
          invitation_expires_at=statement_timestamp() + interval '24 hours'
          WHERE id=$1 AND invitation_pending AND NOT is_active RETURNING id",
    )
    .bind(target)
    .bind(hash(invitation.fragment()))
    .fetch_one(&mut *tx)
    .await
    .map_err(|error| IssueError::database("rotate digest", error))?;
    tx.commit()
        .await
        .map_err(|error| IssueError::database("commit digest", error))?;

    Ok(match deliver(invitation).await {
        Ok(()) => Outcome::Delivered,
        Err(DeliveryNotConfirmed) => Outcome::DeliveryNotConfirmed,
    })
}

#[cfg(test)]
#[path = "invitation_issuance_tests.rs"]
mod tests;
