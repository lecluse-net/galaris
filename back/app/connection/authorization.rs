//! Interactive MCP and Calendar authorization share one pending slot. A
//! reservation is committed before provider I/O. Only its owner can publish
//! the result after rechecking the account, role and provider binding.

use super::{
    administration::{denied, missing},
    calendar_oauth::{hash, read, same_value, write},
    management_read::Metadata,
    management_write::{lock_mutability, lock_personal, recheck},
    oauth::invalid,
};
use crate::core::{http::ApiError, params::crypto::Encryption, user::Actor};
use axum::http::HeaderMap;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{FromRow, PgConnection, Row};

/// Management of an agent never grants access to another person's account.
const OWNER: &str = "c.id=$1 AND (c.user_id=$2 OR EXISTS (
    SELECT FROM public.agents a WHERE a.id=c.agent_id
      AND ($3 OR (a.user_id=$2 AND a.deleted_at IS NULL))))";

pub(super) struct Account {
    pub managed: Option<Metadata>,
    pub service_id: i32,
    pub active: bool,
    pub agent_id: Option<i32>,
    pub user_id: Option<i32>,
}

#[derive(FromRow)]
pub(super) struct Status {
    pub token: Option<String>,
    pub pending: Option<String>,
    pub expires_at: Option<DateTime<Utc>>,
}

impl Account {
    fn new(id: i32, service_id: i32, active: bool, agent_id: Option<i32>, user: i32) -> Self {
        Self {
            managed: agent_id.map(|agent_id| Metadata {
                id,
                service_id,
                active,
                agent_id,
                managed: true,
            }),
            service_id,
            active,
            agent_id,
            user_id: agent_id.is_none().then_some(user),
        }
    }

    /// The status projection only reads the requested grant. Avoid a
    /// separate account search, including for agent-owned connections.
    pub(super) async fn inspect(
        db: &mut PgConnection,
        id: i32,
        actor: &Actor,
        global: bool,
        headers: &HeaderMap,
        calendar: bool,
    ) -> Result<(Self, Option<Status>), ApiError> {
        let row = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"SELECT c.service_id,c.active,c.agent_id,o.connection_id IS NOT NULL AS saved,
                 CASE WHEN $4 THEN o.calendar_grant ELSE o."grant" END AS token,
                 o.pending,o.expires_at
               FROM public.connections c LEFT JOIN public.connection_oauth o ON o.connection_id=c.id
               WHERE {OWNER} AND ($4 OR c.agent_id IS NOT NULL)"#
        )))
        .bind(id)
        .bind(actor.user.id)
        .bind(global)
        .bind(calendar)
        .fetch_optional(db)
        .await?
        .ok_or_else(|| missing(headers))?;
        let account = Self::new(
            id,
            row.try_get("service_id")?,
            row.try_get("active")?,
            row.try_get("agent_id")?,
            actor.user.id,
        );
        let status = row
            .try_get::<bool, _>("saved")?
            .then(|| Status::from_row(&row))
            .transpose()?;
        Ok((account, status))
    }

    pub(super) async fn lock(
        db: &mut PgConnection,
        id: i32,
        actor: &Actor,
        global: bool,
        headers: &HeaderMap,
    ) -> Result<Self, ApiError> {
        let (service, personal) = sqlx::query_as::<_, (i32, bool)>(sqlx::AssertSqlSafe(format!(
            "SELECT c.service_id,c.user_id IS NOT NULL FROM public.connections c WHERE {OWNER}"
        )))
        .bind(id)
        .bind(actor.user.id)
        .bind(global)
        .fetch_optional(&mut *db)
        .await?
        .ok_or_else(|| missing(headers))?;
        let mutable = lock_mutability(db, service, headers).await?;
        let (active, agent) = if personal {
            let active = lock_personal(db, id, actor.user.id, service, headers).await?;
            (active, None)
        } else {
            let account = recheck(db, id, service, actor, global, headers).await?;
            (account.active, Some(account.agent_id))
        };
        if !mutable {
            return Err(denied(headers));
        }
        Ok(Self::new(id, service, active, agent, actor.user.id))
    }
}

pub(super) async fn start(
    db: &mut PgConnection,
    id: i32,
    key: &Encryption,
    nonce: &str,
    pending: &impl Serialize,
    ttl: f64,
) -> Result<(), ApiError> {
    sqlx::query(
        "INSERT INTO public.connection_oauth(connection_id,pending,state_hash,expires_at)
         VALUES($1,$2,$3,clock_timestamp()+make_interval(secs=>$4))
         ON CONFLICT(connection_id) DO UPDATE SET pending=EXCLUDED.pending,
             state_hash=EXCLUDED.state_hash,expires_at=EXCLUDED.expires_at",
    )
    .bind(id)
    .bind(write(pending, key)?)
    .bind(hash(nonce))
    .bind(ttl)
    .execute(db)
    .await?;
    Ok(())
}

/// Never load an existing Calendar or MCP token to validate a new callback.
pub(super) async fn pending(
    db: &mut PgConnection,
    id: i32,
    digest: &str,
    key: &Encryption,
) -> Result<Value, ApiError> {
    let (ciphertext, expected) = sqlx::query_as::<_, (String, String)>(
        "SELECT pending,state_hash FROM public.connection_oauth WHERE connection_id=$1
         AND pending IS NOT NULL AND state_hash IS NOT NULL AND expires_at>clock_timestamp() FOR UPDATE",
    )
    .bind(id)
    .fetch_optional(db)
    .await?
    .ok_or_else(invalid)?;
    if !same_value(digest, &expected) {
        return Err(invalid());
    }
    read(&ciphertext, key)
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Purpose {
    Calendar,
    Mcp,
}

pub(super) struct Reservation {
    id: i32,
    purpose: Purpose,
    generation: String,
    device: Option<String>,
}

pub(super) enum Outcome {
    Grant(String),
    SlowDown(String),
    Reject,
    Waiting,
}

pub(super) enum Revocation {
    Account(i32, Purpose),
    ServiceMcp(i32),
}

/// Retiring a Service's MCP authentication must leave its independent
/// Calendar grants and in-flight redirects intact. Read only the pending
/// ciphertext and presence flags in bounded batches under the Service lock.
pub(super) async fn revoke(
    db: &mut PgConnection,
    scope: Revocation,
    key: Option<&Encryption>,
) -> Result<(), sqlx::Error> {
    let (service, account, calendar) = match scope {
        Revocation::Account(id, purpose) => (None, Some(id), matches!(purpose, Purpose::Calendar)),
        Revocation::ServiceMcp(id) => (Some(id), None, false),
    };
    const LIMIT: i64 = 64;
    let mut after = None::<i32>;
    loop {
        let rows = sqlx::query_as::<_, (i32, Option<String>, Option<String>, bool, bool)>(
            r#"SELECT o.connection_id,o.pending,o.state_hash,
                o.calendar_grant IS NOT NULL,o."grant" IS NOT NULL
               FROM public.connection_oauth o JOIN public.connections c ON c.id=o.connection_id
               WHERE ($1::int IS NULL OR c.service_id=$1) AND ($2::int IS NULL OR o.connection_id=$2)
                 AND ($3::int IS NULL OR o.connection_id>$3)
               ORDER BY o.connection_id LIMIT $4 FOR UPDATE OF o"#,
        )
        .bind(service)
        .bind(account)
        .bind(after)
        .bind(LIMIT)
        .fetch_all(&mut *db)
        .await?;
        let full = rows.len() == LIMIT as usize;
        let mut remove = Vec::new();
        let mut update = Vec::new();
        let mut consumed = Vec::new();
        for (id, pending, state, has_calendar, has_mcp) in rows {
            after = Some(id);
            let own = if let Some(value) = pending.as_deref() {
                let pending = key
                    .and_then(|key| read::<Value>(value, key).ok())
                    .ok_or_else(|| sqlx::Error::Protocol("Invalid pending authorization".into()))?;
                (pending["grant"]["purpose"] == "calendar") == calendar
            } else {
                let other = if calendar { "mcp:" } else { "calendar:" };
                state
                    .as_deref()
                    .is_none_or(|value| !value.starts_with(other))
            };
            let (revoke, retain) = if calendar {
                (has_calendar, has_mcp)
            } else {
                (has_mcp, has_calendar)
            };
            if own && !retain {
                remove.push(id);
            } else if revoke || (own && (pending.is_some() || state.is_some())) {
                update.push(id);
                consumed.push(own);
            }
        }
        if !remove.is_empty() {
            sqlx::query("DELETE FROM public.connection_oauth WHERE connection_id=ANY($1)")
                .bind(remove)
                .execute(&mut *db)
                .await?;
        }
        if !update.is_empty() {
            sqlx::query(
                r#"UPDATE public.connection_oauth o SET
                    calendar_grant=CASE WHEN $3 THEN NULL ELSE o.calendar_grant END,
                    "grant"=CASE WHEN $3 THEN o."grant" ELSE NULL END,
                    pending=CASE WHEN r.consumed THEN NULL ELSE o.pending END,
                    state_hash=CASE WHEN r.consumed THEN NULL ELSE o.state_hash END,
                    expires_at=CASE WHEN r.consumed THEN NULL ELSE o.expires_at END
                   FROM unnest($1::int[], $2::bool[]) r(id,consumed)
                   WHERE o.connection_id=r.id"#,
            )
            .bind(update)
            .bind(consumed)
            .bind(calendar)
            .execute(&mut *db)
            .await?;
        }
        if !full {
            return Ok(());
        }
    }
}

impl Reservation {
    /// Consume the redirect exactly once, including a declined callback.
    pub(super) async fn callback(
        db: &mut PgConnection,
        id: i32,
        digest: &str,
        purpose: Purpose,
    ) -> Result<Self, ApiError> {
        let prefix = match purpose {
            Purpose::Calendar => "calendar",
            Purpose::Mcp => "mcp",
        };
        let mut generation = format!("{prefix}:{digest}");
        generation.truncate(64);
        sqlx::query(
            "UPDATE public.connection_oauth SET pending=NULL,expires_at=NULL,state_hash=$2
             WHERE connection_id=$1 AND state_hash=$3 AND pending IS NOT NULL RETURNING connection_id",
        )
        .bind(id)
        .bind(&generation)
        .bind(digest)
        .fetch_optional(db)
        .await?
        .ok_or_else(invalid)?;
        Ok(Self {
            id,
            purpose,
            generation,
            device: None,
        })
    }

    /// Two polls can share a nonce. The encrypted reservation also binds
    /// the provider response to this particular polling interval.
    pub(super) async fn poll(
        db: &mut PgConnection,
        id: i32,
        generation: String,
        device: String,
    ) -> Result<Self, ApiError> {
        sqlx::query(
            "UPDATE public.connection_oauth SET pending=$2
             WHERE connection_id=$1 AND state_hash=$3 AND pending IS NOT NULL RETURNING connection_id",
        )
        .bind(id)
        .bind(&device)
        .bind(&generation)
        .fetch_optional(db)
        .await?
        .ok_or_else(invalid)?;
        Ok(Self {
            id,
            purpose: Purpose::Mcp,
            generation,
            device: Some(device),
        })
    }

    /// Validate ownership in the statement applying the result. A pending
    /// poll is read-only and retains its lock until the caller ends the check.
    pub(super) async fn finish(
        self,
        db: &mut PgConnection,
        outcome: Outcome,
    ) -> Result<(), ApiError> {
        let condition = "WHERE connection_id=$1 AND state_hash=$2
            AND pending IS NOT DISTINCT FROM $3::text
            AND ($3::text IS NULL OR expires_at>clock_timestamp())";
        let (action, value) = match outcome {
            Outcome::Grant(value) => {
                let column = match self.purpose {
                    Purpose::Calendar => "calendar_grant",
                    Purpose::Mcp => "\"grant\"",
                };
                (
                    format!(
                        "UPDATE public.connection_oauth SET {column}=$4,pending=NULL,
                        state_hash=NULL,expires_at=NULL {condition} RETURNING connection_id"
                    ),
                    Some(value),
                )
            }
            Outcome::SlowDown(value) => (
                format!(
                    "UPDATE public.connection_oauth SET pending=$4 {condition} RETURNING connection_id"
                ),
                Some(value),
            ),
            Outcome::Reject => (
                format!(
                    "UPDATE public.connection_oauth SET pending=NULL,state_hash=NULL,
                    expires_at=NULL {condition} RETURNING connection_id"
                ),
                None,
            ),
            Outcome::Waiting => (
                format!("SELECT connection_id FROM public.connection_oauth {condition} FOR UPDATE"),
                None,
            ),
        };
        let mut query = sqlx::query(sqlx::AssertSqlSafe(action.as_str()))
            .bind(self.id)
            .bind(self.generation)
            .bind(self.device);
        if let Some(value) = value {
            query = query.bind(value);
        }
        query.fetch_optional(db).await?.ok_or_else(invalid)?;
        Ok(())
    }
}
