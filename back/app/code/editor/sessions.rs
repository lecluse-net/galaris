//! Authoritative editor leases. Gateway and worker checks need the account
//! fingerprint, never the repository paths. Only checkout controls load both.
use super::*;
use crate::{app::code::lock_editor_runtime, core::user::Actor};
use sqlx::PgPool;
use std::sync::LazyLock;

#[derive(sqlx::FromRow)]
pub(super) struct Permit {
    user_id: i32,
    role_id: Option<i32>,
    pub(super) cookie_digest: Option<String>,
    pub(super) connection_id: i32,
    agent_id: i32,
    connection_fingerprint: String,
}

#[derive(sqlx::FromRow)]
pub(super) struct Lease {
    #[sqlx(flatten)]
    pub(super) permit: Permit,
    session_family: String,
    pub(super) ticket_digest: Option<String>,
    pub(super) mode: String,
    pub(super) workspace_id: Uuid,
    pub(super) root: String,
    pub(super) home: String,
    git_paths: sqlx::types::Json<Vec<String>>,
    generation: String,
}

const ACCESS: &str =
    "s.user_id,s.role_id,s.cookie_digest,w.connection_id,w.agent_id,w.connection_fingerprint
         FROM public.code_sessions s
         JOIN public.code_workspaces w ON w.id=s.workspace_id
         JOIN public.code_grants g ON g.workspace_id=w.id AND g.user_id=s.user_id
         JOIN public.users u ON u.id=s.user_id AND u.is_active AND u.auth_version=s.auth_version
         WHERE s.id=$1 AND (NOT s.role_bound OR s.role_id IS NOT NULL)
           AND (s.mode='read' OR g.mode='edit')
           AND (($2 AND s.state IN ('ready','closed','failed')) OR
                ((s.state='ready' OR ($3 AND s.state='opening')) AND s.expires_at>clock_timestamp()
                 AND s.created_at + interval '1 day'>clock_timestamp()))
           AND EXISTS(SELECT FROM public.user_refresh_sessions f
                      WHERE f.user_id=s.user_id AND f.family_id=s.session_family
                      AND f.revoked_at IS NULL AND f.expires_at>clock_timestamp())
         FOR UPDATE OF s FOR SHARE OF g,u,w";

static PERMIT: LazyLock<String> = LazyLock::new(|| format!("SELECT {ACCESS}"));
static CHECKOUT: LazyLock<String> = LazyLock::new(|| {
    format!(
    "SELECT s.session_family,s.mode,s.workspace_id,
            CASE WHEN s.ticket_expires_at>clock_timestamp() THEN s.ticket_digest END AS ticket_digest,
            w.root,w.home,w.git_paths,w.generation,{ACCESS}"
)
});

fn target_error(error: ConsoleError) -> ApiError {
    match error {
        ConsoleError::Storage | ConsoleError::Transport => offline("Editor target unavailable"),
        _ => denied(),
    }
}

impl Permit {
    async fn authorize(&self, tx: &mut Transaction<'_, Postgres>) -> Result<(), ApiError> {
        if !authorize::lock_any(tx, self.user_id, self.role_id, &["CODE_ACCESS"]).await? {
            return Err(denied());
        }
        Ok(())
    }

    pub(super) async fn lock(
        tx: &mut Transaction<'_, Postgres>,
        id: Uuid,
        include_opening: bool,
    ) -> Result<Self, ApiError> {
        let permit = sqlx::query_as::<_, Self>(PERMIT.as_str())
            .bind(id)
            .bind(false)
            .bind(include_opening)
            .fetch_optional(&mut **tx)
            .await?
            .ok_or_else(denied)?;
        permit.authorize(tx).await?;
        Ok(permit)
    }

    pub(super) async fn connection(
        &self,
        state: &AppState,
        tx: &mut Transaction<'_, Postgres>,
    ) -> Result<BoundConsole, ApiError> {
        let key = state.encryption.as_deref().ok_or_else(ApiError::internal)?;
        let console = BoundConsole::resolve(tx, self.connection_id, self.agent_id, key)
            .await
            .map_err(target_error)?;
        if !console.matches_fingerprint(&self.connection_fingerprint) {
            return Err(denied());
        }
        Ok(console)
    }
}

impl Lease {
    pub(super) async fn lock(
        tx: &mut Transaction<'_, Postgres>,
        id: Uuid,
        resuming: bool,
    ) -> Result<Self, ApiError> {
        let lease = sqlx::query_as::<_, Self>(CHECKOUT.as_str())
            .bind(id)
            .bind(resuming)
            .bind(false)
            .fetch_optional(&mut **tx)
            .await?
            .ok_or_else(denied)?;
        lease.permit.authorize(tx).await?;
        Ok(lease)
    }

    pub(super) fn owned(&self, actor: &Actor) -> bool {
        self.permit.user_id == actor.user.id
            && actor.session_family.as_ref() == Some(&self.session_family)
    }

    pub(super) async fn target(
        &self,
        state: &AppState,
        tx: &mut Transaction<'_, Postgres>,
    ) -> Result<(BoundConsole, RepositoryTarget), ApiError> {
        // Never send the saved path to a different SSH account.
        let console = self.permit.connection(state, tx).await?;
        let target = console
            .discover_repository(self.root.clone())
            .await
            .map_err(target_error)?;
        let observed = &target.checkout;
        if observed.home != self.home
            || observed.root != self.root
            || observed.git_paths != self.git_paths.0
            || observed.generation != self.generation
            || observed.connection_fingerprint != self.permit.connection_fingerprint
        {
            return Err(denied());
        }
        Ok((console, target))
    }
}

/// The one-use ticket was presented before its deadline under this same
/// row lock. Recheck the live lease and user rights after SSH without
/// counting the server's discovery time against the client's submission.
pub(super) async fn launch(
    tx: &mut Transaction<'_, Postgres>,
    id: Uuid,
    presented: &str,
    cookie: &str,
) -> Result<(), ApiError> {
    Permit::lock(tx, id, false).await?;
    let changed = sqlx::query(
        "UPDATE public.code_sessions SET ticket_digest=NULL,ticket_expires_at=NULL,cookie_digest=$2
         WHERE id=$1 AND ticket_digest=$3 AND expires_at>clock_timestamp()
           AND created_at + interval '1 day'>clock_timestamp()",
    )
    .bind(id)
    .bind(digest(cookie))
    .bind(presented)
    .execute(&mut **tx)
    .await?;
    if changed.rows_affected() != 1 {
        return Err(denied());
    }
    Ok(())
}

pub(super) async fn heartbeat(
    tx: &mut Transaction<'_, Postgres>,
    id: Uuid,
    actor: &Actor,
) -> Result<String, ApiError> {
    // Pin the family and lease before touching the broker. A late reply cannot
    // retire a new cookie installed by a concurrent recovery.
    let phase: String = sqlx::query_scalar(
        "SELECT state FROM public.code_sessions WHERE id=$1 AND user_id=$2 AND session_family=$3 FOR UPDATE",
    ).bind(id).bind(actor.user.id).bind(&actor.session_family).fetch_optional(&mut **tx).await?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Editor session unavailable"))?;
    if matches!(phase.as_str(), "opening" | "closing") {
        return Err(offline("Editor session transition in progress"));
    }
    Ok(phase)
}

pub(super) async fn renew(tx: &mut Transaction<'_, Postgres>, id: Uuid) -> Result<(), ApiError> {
    // Reverify permission and expiry after the remote operation.
    Permit::lock(tx, id, false).await?;
    sqlx::query("UPDATE public.code_sessions SET expires_at=clock_timestamp()+interval '10 minutes' WHERE id=$1")
        .bind(id).execute(&mut **tx).await?;
    Ok(())
}

pub(super) async fn wake(tx: &mut Transaction<'_, Postgres>) -> Result<(), ApiError> {
    crate::core::websocket::notify(tx, "editor.wake", None, serde_json::Value::Null).await?;
    Ok(())
}

pub(super) async fn failed(tx: &mut Transaction<'_, Postgres>, id: Uuid) -> Result<(), ApiError> {
    sqlx::query(
        "UPDATE public.code_sessions SET state='failed',ticket_digest=NULL,
                 ticket_expires_at=NULL,cookie_digest=NULL WHERE id=$1",
    )
    .bind(id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

const BATCH: usize = 128;

pub(super) async fn pending(pool: &PgPool) -> Result<(Vec<Uuid>, bool), sqlx::Error> {
    let mut ids = sqlx::query_scalar(
        "SELECT id FROM public.code_sessions WHERE state IN ('opening','ready','closing','failed')
         ORDER BY reconciled_at NULLS FIRST,created_at,id LIMIT $1",
    )
    .bind((BATCH + 1) as i64)
    .fetch_all(pool)
    .await?;
    let backlog = ids.len() > BATCH;
    ids.truncate(BATCH);
    Ok((ids, backlog))
}

/// Skip a session undergoing an external operation. All ordinary batches fit
/// in a scan, so healthy leases only rotate if a backlog or failure occurred.
pub(in crate::app::code) async fn transition(
    state: &AppState,
    id: Uuid,
    rotate: bool,
) -> Result<Option<i32>, ApiError> {
    let mut tx = state.pool.begin().await?;
    let Some((connection, closing)) = sqlx::query_as::<_, (i32, bool)>(
        "SELECT w.connection_id,s.state IN ('closing','failed') FROM public.code_sessions s
         JOIN public.code_workspaces w ON w.id=s.workspace_id
         WHERE s.id=$1 AND s.state IN ('opening','ready','closing','failed')
         FOR UPDATE OF s SKIP LOCKED",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Ok(None);
    };
    let authorized = async {
        if closing {
            return Err(denied());
        }
        let permit = Permit::lock(&mut tx, id, true).await?;
        permit.connection(state, &mut tx).await?;
        Ok(())
    }
    .await;
    if matches!(&authorized, Err(error) if error.status() == StatusCode::FORBIDDEN) {
        // Commit revocation before stopping the process. A cancelled
        // transport leaves a retryable closing record, never a live cookie.
        sqlx::query("UPDATE public.code_sessions SET state='closing',cookie_digest=NULL,
                     ticket_digest=NULL,ticket_expires_at=NULL,reconciled_at=clock_timestamp() WHERE id=$1")
            .bind(id).execute(&mut *tx).await?;
        tx.commit().await?;
        return Ok(Some(connection));
    }
    if rotate || authorized.is_err() {
        sqlx::query("UPDATE public.code_sessions SET reconciled_at=clock_timestamp() WHERE id=$1")
            .bind(id)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    authorized.map(|()| None)
}

pub(super) async fn closing(
    tx: &mut Transaction<'_, Postgres>,
    state: &AppState,
    id: Uuid,
    connection: i32,
) -> Result<Option<BoundConsole>, ApiError> {
    lock_editor_runtime(tx, connection).await?;
    let row: Option<(i32, String)> = sqlx::query_as(
        "SELECT w.agent_id,w.connection_fingerprint
         FROM public.code_sessions s JOIN public.code_workspaces w ON w.id=s.workspace_id
         WHERE s.id=$1 AND s.state='closing' AND w.connection_id=$2 FOR UPDATE OF s",
    )
    .bind(id)
    .bind(connection)
    .fetch_optional(&mut **tx)
    .await?;
    let Some((agent, fingerprint)) = row else {
        return Ok(None);
    };
    let key = state.encryption.as_deref().ok_or_else(ApiError::internal)?;
    let console = BoundConsole::resolve(tx, connection, agent, key)
        .await
        .map_err(|_| denied())?;
    if !console.matches_fingerprint(&fingerprint) {
        return Err(denied());
    }
    Ok(Some(console))
}

pub(super) async fn closed(
    pool: &PgPool,
    id: Uuid,
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE public.code_sessions SET state='closed' WHERE id=$1 AND state='closing'")
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}
