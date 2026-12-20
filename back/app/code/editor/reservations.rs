//! The account lock always precedes the user quota lock. Persist a reservation
//! before starting the editor, then recheck its exact ticket in a new transaction.
use super::*;
use crate::{app::code::lock_editor_runtime, core::user::Actor};
use chrono::{DateTime, Utc};
use sqlx::PgPool;

const USER_LIMIT: i64 = 8;

pub(super) fn forbidden() -> ApiError {
    ApiError::new(StatusCode::FORBIDDEN, "Editor access or target changed")
}

fn unavailable() -> ApiError {
    ApiError::new(
        StatusCode::FORBIDDEN,
        "Repository unavailable or target changed",
    )
}

async fn lock(
    tx: &mut Transaction<'_, Postgres>,
    connection: i32,
    user: i32,
) -> Result<(), ApiError> {
    lock_editor_runtime(tx, connection).await?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(8_200_000_000_i64 + i64::from(user))
        .execute(&mut **tx)
        .await?;
    Ok(())
}

pub(super) struct Opening {
    pub(super) id: Uuid,
    pub(super) connection: i32,
    pub(super) token: String,
    reset: bool,
    pub(super) recovery: Option<bool>,
}

impl Opening {
    pub(super) async fn reserve(
        pool: &PgPool,
        actor: &Actor,
        workspace: Uuid,
        mode: Option<&str>,
    ) -> Result<Self, ApiError> {
        let mut tx = pool.begin().await?;
        let (connection, grant): (i32, String) = sqlx::query_as(
            "SELECT w.connection_id,g.mode FROM public.code_workspaces w
             JOIN public.code_grants g ON g.workspace_id=w.id WHERE w.id=$1 AND g.user_id=$2",
        )
        .bind(workspace)
        .bind(actor.user.id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(unavailable)?;
        let mode = mode.unwrap_or(&grant);
        if mode == "edit" && grant != "edit" {
            return Err(unavailable());
        }
        lock(&mut tx, connection, actor.user.id).await?;
        let previous: Option<(Uuid, String, bool)> = sqlx::query_as(
            "SELECT id,state,expires_at<=clock_timestamp() OR created_at+interval '1 day'<=clock_timestamp()
             FROM public.code_sessions WHERE workspace_id=$1 AND user_id=$2 AND mode=$3
             AND ((state IN ('ready','opening') AND session_family=$4) OR state IN ('closed','failed'))
             ORDER BY (state IN ('ready','opening')) DESC,created_at DESC LIMIT 1 FOR UPDATE",
        ).bind(workspace).bind(actor.user.id).bind(mode).bind(&actor.session_family)
            .fetch_optional(&mut *tx).await?;
        let (id, phase, expired) =
            previous.unwrap_or_else(|| (Uuid::new_v4(), String::new(), false));
        if phase == "opening" && !expired {
            return Err(offline("code_editor_busy"));
        }
        let reset = phase != "ready" || expired;
        let token = credential()?;
        let reserved = sqlx::query(
            "INSERT INTO public.code_sessions(id,workspace_id,user_id,role_id,role_bound,session_family,
                 auth_version,mode,state,ticket_digest,expires_at)
             SELECT $1,$2,$3,$4,$4::integer IS NOT NULL,$5,$6,$7,'opening',$8,clock_timestamp()+interval '10 minutes'
             WHERE (SELECT count(*) FROM public.code_sessions
                    WHERE user_id=$3 AND id<>$1 AND state IN ('opening','ready')) < $10
             ON CONFLICT(id) DO UPDATE SET state='opening',role_id=excluded.role_id,role_bound=excluded.role_bound,
                 session_family=excluded.session_family,auth_version=excluded.auth_version,
                 cookie_digest=CASE WHEN $9 THEN NULL ELSE code_sessions.cookie_digest END,
                 ticket_digest=excluded.ticket_digest,ticket_expires_at=NULL,expires_at=excluded.expires_at",
        ).bind(id).bind(workspace).bind(actor.user.id).bind(actor.role_id).bind(&actor.session_family)
            .bind(actor.auth_version).bind(mode).bind(digest(&token)).bind(reset)
            .bind(USER_LIMIT).execute(&mut *tx).await?;
        if reserved.rows_affected() != 1 {
            return Err(offline("code_editor_busy"));
        }
        tx.commit().await?;
        Ok(Self {
            id,
            connection,
            token,
            reset,
            recovery: None,
        })
    }

    pub(super) async fn recover(
        tx: &mut Transaction<'_, Postgres>,
        actor: &Actor,
        id: Uuid,
        automatic: bool,
    ) -> Result<Lease, ApiError> {
        let connection: i32 = sqlx::query_scalar(
            "SELECT w.connection_id FROM public.code_sessions s
             JOIN public.code_workspaces w ON w.id=s.workspace_id
             WHERE s.id=$1 AND s.user_id=$2 AND s.session_family=$3
             AND (NOT $4 OR s.created_at+interval '1 day'>clock_timestamp())",
        )
        .bind(id)
        .bind(actor.user.id)
        .bind(&actor.session_family)
        .bind(automatic)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or_else(forbidden)?;
        lock(tx, connection, actor.user.id).await?;
        let row = Lease::lock(tx, id, true).await?;
        if !row.owned(actor) || row.permit.connection_id != connection {
            return Err(forbidden());
        }
        let full = sqlx::query_scalar::<_, bool>(
            "SELECT count(*) >= $3 FROM public.code_sessions WHERE user_id=$1 AND id<>$2
             AND state IN ('opening','ready')",
        )
        .bind(actor.user.id)
        .bind(id)
        .bind(USER_LIMIT)
        .fetch_one(&mut **tx)
        .await?;
        if full {
            return Err(offline("code_editor_busy"));
        }
        Ok(row)
    }

    pub(super) async fn reopen(
        mut tx: Transaction<'_, Postgres>,
        id: Uuid,
        connection: i32,
        automatic: bool,
        restarted: bool,
    ) -> Result<Self, ApiError> {
        let token = credential()?;
        sqlx::query(
            "UPDATE public.code_sessions SET state='opening',cookie_digest=NULL,ticket_digest=$2,
             ticket_expires_at=NULL,expires_at=clock_timestamp()+interval '10 minutes' WHERE id=$1",
        )
        .bind(id)
        .bind(digest(&token))
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(Self {
            id,
            connection,
            token,
            reset: !automatic,
            recovery: Some(restarted),
        })
    }

    pub(super) async fn claim(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        actor: &Actor,
    ) -> Result<(), ApiError> {
        lock(tx, self.connection, actor.user.id).await?;
        // The provisional ready state is invisible outside this transaction.
        // Match our durable operation before contacting the runtime.
        let changed = sqlx::query(
            "UPDATE public.code_sessions SET state='ready',
             created_at=CASE WHEN $3 THEN clock_timestamp() ELSE created_at END
             WHERE id=$1 AND state='opening' AND ticket_digest=$2",
        )
        .bind(self.id)
        .bind(digest(&self.token))
        .bind(self.reset)
        .execute(&mut **tx)
        .await?;
        if changed.rows_affected() != 1 {
            return Err(offline("code_editor_updating"));
        }
        // A ready session needs lease checks and a failed start needs cleanup.
        // Deliver the wake only when the final state commits.
        sessions::wake(tx).await
    }

    pub(super) async fn finish(
        &self,
        mut tx: Transaction<'_, Postgres>,
    ) -> Result<DateTime<Utc>, ApiError> {
        let expires_at: DateTime<Utc> = sqlx::query_scalar(
            "UPDATE public.code_sessions SET expires_at=clock_timestamp()+interval '10 minutes',
             ticket_digest=CASE WHEN $2 THEN NULL ELSE ticket_digest END,
             ticket_expires_at=CASE WHEN $2 THEN NULL ELSE clock_timestamp()+interval '60 seconds' END,
             cookie_digest=CASE WHEN $2 THEN ticket_digest ELSE cookie_digest END
             WHERE id=$1 AND created_at + interval '1 day'>clock_timestamp() RETURNING expires_at",
        ).bind(self.id).bind(self.recovery.is_some()).fetch_optional(&mut *tx).await?.ok_or_else(forbidden)?;
        tx.commit().await?;
        Ok(expires_at)
    }
}
