//! Own the browser-session transaction in SQLx, including replay revocation.

use std::io::{BufRead, Write};

use galaris_database::{Connection, Error, PgConnection, Postgres, Row, Settings, Transaction, query, query_scalar};
use galaris_runtime_protocol::{receive, send};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::refresh::{SessionState, hash, replacement, session_state};

#[derive(Serialize)]
pub struct RefreshUser {
    pub id: i32,
    pub email: String,
    pub display_name: Option<String>,
    pub auth_version: i32,
}

#[derive(Serialize)]
pub struct RefreshCredential {
    pub user: RefreshUser,
    pub family: String,
    pub token: String,
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RotationOutcome {
    Rotated(RefreshCredential),
    Reused(RefreshCredential),
    Unknown,
    Expired,
    Replay,
    Inactive,
}

pub struct RefreshPolicy<'a> {
    signing_key: &'a str,
    expiry_seconds: f64,
    grace_micros: i64,
}

impl<'a> RefreshPolicy<'a> {
    pub fn new(signing_key: &'a str, expiry_days: u32, grace_seconds: u32) -> Result<Self, &'static str> {
        if signing_key.trim().chars().count() < 32 || expiry_days == 0 {
            return Err("invalid browser refresh configuration");
        }
        Ok(Self {
            signing_key,
            expiry_seconds: f64::from(expiry_days) * 86_400.0,
            grace_micros: i64::from(grace_seconds) * 1_000_000,
        })
    }

    pub(super) fn signing_key(&self) -> &str {
        self.signing_key
    }
}

fn browser_agent(value: Option<&str>) -> Option<String> {
    value.filter(|value| !value.is_empty()).map(|value| value.chars().take(512).collect())
}

/// Store a freshly generated cookie only after the caller locked and validated its account.
pub(super) async fn create_locked(
    tx: &mut Transaction<'_, Postgres>,
    user: RefreshUser,
    token: String,
    user_agent: Option<&str>,
    policy: &RefreshPolicy<'_>,
) -> Result<RefreshCredential, Error> {
    let family = query_scalar(
        "INSERT INTO public.user_refresh_sessions (user_id, family_id, token_hash, expires_at, user_agent)
         VALUES ($1, gen_random_uuid()::text, $2, statement_timestamp() + make_interval(secs => $3), $4)
         RETURNING family_id",
    )
    .bind(user.id)
    .bind(hash(&token))
    .bind(policy.expiry_seconds)
    .bind(browser_agent(user_agent))
    .fetch_one(&mut **tx)
    .await?;
    Ok(RefreshCredential { user, family, token })
}

struct LockedOwner {
    user: RefreshUser,
    is_active: bool,
}

async fn lock_owner(
    tx: &mut Transaction<'_, Postgres>, token_hash: &str,
) -> Result<Option<LockedOwner>, Error> {
    // Lock the account (not only a single credential) before looking at mutable
    // refresh state. Legacy password, MFA and activation writers use this lock.
    query(
        "SELECT u.id, u.email, u.display_name, u.auth_version, u.is_active
         FROM public.users AS u WHERE u.id = (
           SELECT s.user_id FROM public.user_refresh_sessions AS s WHERE s.token_hash = $1
         ) FOR UPDATE OF u",
    )
    .bind(token_hash)
    .fetch_optional(&mut **tx)
    .await?
    .map(|row| Ok(LockedOwner {
        user: RefreshUser {
            id: row.try_get("id")?, email: row.try_get("email")?,
            display_name: row.try_get("display_name")?, auth_version: row.try_get("auth_version")?,
        },
        is_active: row.try_get("is_active")?,
    }))
    .transpose()
}

struct LockedSession {
    id: i32,
    family: String,
    user_agent: Option<String>,
    checked_at: String,
    expires_in_micros: i64,
    revoked_age_micros: Option<i64>,
}

async fn lock_session(
    tx: &mut Transaction<'_, Postgres>, user_id: i32, token_hash: &str,
) -> Result<Option<LockedSession>, Error> {
    // This statement starts after the owner lock was acquired and thus sees a
    // replacement or revocation committed by the previous lock holder.
    query(
        "SELECT id, family_id, user_agent, statement_timestamp()::text AS checked_at,
             (extract(epoch FROM expires_at - statement_timestamp()) * 1000000)::bigint AS expires_in_micros,
             (extract(epoch FROM statement_timestamp() - revoked_at) * 1000000)::bigint AS revoked_age_micros
         FROM public.user_refresh_sessions WHERE user_id = $1 AND token_hash = $2 FOR UPDATE",
    )
    .bind(user_id)
    .bind(token_hash)
    .fetch_optional(&mut **tx)
    .await?
    .map(|row| Ok(LockedSession {
        id: row.try_get("id")?, family: row.try_get("family_id")?, user_agent: row.try_get("user_agent")?,
        checked_at: row.try_get("checked_at")?, expires_in_micros: row.try_get("expires_in_micros")?,
        revoked_age_micros: row.try_get("revoked_age_micros")?,
    }))
    .transpose()
}

async fn revoke_family(
    tx: &mut Transaction<'_, Postgres>, user_id: i32, family: &str, checked_at: Option<&str>,
) -> Result<(), Error> {
    query(
        "UPDATE public.user_refresh_sessions
         SET revoked_at = COALESCE($3::text::timestamptz, statement_timestamp())
         WHERE user_id = $1 AND family_id = $2 AND revoked_at IS NULL",
    )
    .bind(user_id)
    .bind(family)
    .bind(checked_at)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Revoke all of the locked account's browser sessions, keeping prior
/// revocation timestamps and unrelated accounts and API tokens intact.
pub(super) async fn revoke_all_locked(
    tx: &mut Transaction<'_, Postgres>,
    user_id: i32,
) -> Result<(), Error> {
    query("UPDATE public.user_refresh_sessions SET revoked_at=statement_timestamp()
           WHERE user_id=$1 AND revoked_at IS NULL")
        .bind(user_id).execute(&mut **tx).await?;
    Ok(())
}

async fn rotate_locked(
    tx: &mut Transaction<'_, Postgres>, token: &str, user_agent: Option<&str>, policy: &RefreshPolicy<'_>,
) -> Result<RotationOutcome, Error> {
    let token_hash = hash(token);
    let Some(owner) = lock_owner(tx, &token_hash).await? else {
        return Ok(RotationOutcome::Unknown);
    };
    let Some(session) = lock_session(tx, owner.user.id, &token_hash).await? else {
        return Ok(RotationOutcome::Unknown);
    };

    match session_state(session.expires_in_micros, session.revoked_age_micros, policy.grace_micros) {
        SessionState::Expired => {
            if session.revoked_age_micros.is_none() {
                query("UPDATE public.user_refresh_sessions SET revoked_at = $2::text::timestamptz WHERE id = $1")
                    .bind(session.id).bind(&session.checked_at).execute(&mut **tx).await?;
            }
            Ok(RotationOutcome::Expired)
        }
        SessionState::Replay => {
            revoke_family(tx, owner.user.id, &session.family, Some(&session.checked_at)).await?;
            Ok(RotationOutcome::Replay)
        }
        SessionState::CheckReplacement => {
            let token = replacement(policy.signing_key, token);
            let replacement_exists: bool = query_scalar(
                "SELECT EXISTS (SELECT FROM public.user_refresh_sessions
                     WHERE user_id = $1 AND family_id = $2 AND token_hash = $3
                       AND revoked_at IS NULL AND expires_at > $4::text::timestamptz)",
            )
            .bind(owner.user.id).bind(&session.family).bind(hash(&token)).bind(&session.checked_at)
            .fetch_one(&mut **tx).await?;
            if owner.is_active && replacement_exists {
                Ok(RotationOutcome::Reused(RefreshCredential { user: owner.user, family: session.family, token }))
            } else {
                revoke_family(tx, owner.user.id, &session.family, Some(&session.checked_at)).await?;
                Ok(RotationOutcome::Replay)
            }
        }
        SessionState::CheckOwner => {
            if !owner.is_active {
                revoke_family(tx, owner.user.id, &session.family, Some(&session.checked_at)).await?;
                return Ok(RotationOutcome::Inactive);
            }
            let token = replacement(policy.signing_key, token);
            let user_agent = browser_agent(user_agent).or(session.user_agent);
            query(
                "UPDATE public.user_refresh_sessions
                 SET last_used_at = $2::text::timestamptz, revoked_at = $2::text::timestamptz WHERE id = $1",
            )
            .bind(session.id).bind(&session.checked_at).execute(&mut **tx).await?;
            query(
                "INSERT INTO public.user_refresh_sessions (user_id, family_id, token_hash, expires_at, user_agent)
                 VALUES ($1, $2, $3, $4::text::timestamptz + make_interval(secs => $5), $6)",
            )
            .bind(owner.user.id).bind(&session.family).bind(hash(&token)).bind(&session.checked_at)
            .bind(policy.expiry_seconds).bind(user_agent).execute(&mut **tx).await?;
            Ok(RotationOutcome::Rotated(RefreshCredential { user: owner.user, family: session.family, token }))
        }
    }
}

/// Rotate or classify a credential. Success, expiry and replay may mutate
/// storage, so callers must not treat a negative outcome as a rolled-back write.
pub async fn rotate(
    connection: &mut PgConnection, token: &str, user_agent: Option<&str>, policy: &RefreshPolicy<'_>,
) -> Result<RotationOutcome, Error> {
    let mut tx = connection.begin_with("BEGIN ISOLATION LEVEL READ COMMITTED").await?;
    let outcome = rotate_locked(&mut tx, token, user_agent, policy).await?;
    tx.commit().await?;
    Ok(outcome)
}

/// Revoke the family represented by a browser cookie, including a rotated
/// ancestor. This takes the same account lock as rotation.
pub async fn revoke(connection: &mut PgConnection, token: &str) -> Result<bool, Error> {
    let mut tx = connection.begin_with("BEGIN ISOLATION LEVEL READ COMMITTED").await?;
    let token_hash = hash(token);
    let mut found = false;
    if let Some(owner) = lock_owner(&mut tx, &token_hash).await? {
        let family: Option<String> = query_scalar(
            "SELECT family_id FROM public.user_refresh_sessions
             WHERE user_id = $1 AND token_hash = $2 FOR UPDATE",
        ).bind(owner.user.id).bind(token_hash).fetch_optional(&mut *tx).await?;
        if let Some(family) = family {
            revoke_family(&mut tx, owner.user.id, &family, None).await?;
            found = true;
        }
    }
    tx.commit().await?;
    Ok(found)
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    Rotate {
        database: Settings, token: String, signing_key: String, user_agent: Option<String>,
        expiry_days: u32, grace_seconds: u32,
    },
    Revoke { database: Settings, token: String },
}

/// Private process adapter for qualification with the established PostgreSQL fixture.
pub fn run(input: &mut impl BufRead, output: &mut impl Write) -> Result<(), String> {
    let request: Request = serde_json::from_value(receive(input)?)
        .map_err(|_| "invalid browser session request")?;
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()
        .map_err(|_| "could not start browser session runtime")?;
    let outcome = runtime.block_on(async {
        match request {
            Request::Rotate { database, token, signing_key, user_agent, expiry_days, grace_seconds } => {
                let policy = RefreshPolicy::new(&signing_key, expiry_days, grace_seconds)?;
                let mut connection = database.connect_for_write("galaris-browser-sessions").await?;
                let outcome = rotate(&mut connection, &token, user_agent.as_deref(), &policy).await
                    .map_err(|error| database.diagnostic(&error))?;
                Ok::<_, String>(json!(outcome))
            }
            Request::Revoke { database, token } => {
                let mut connection = database.connect_for_write("galaris-browser-sessions").await?;
                let found = revoke(&mut connection, &token).await.map_err(|error| database.diagnostic(&error))?;
                Ok(json!(found))
            }
        }
    })?;
    send(output, outcome).map_err(str::to_owned)
}
