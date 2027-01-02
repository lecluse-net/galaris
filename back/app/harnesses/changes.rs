//! A selection owns its frozen endpoint identity. Changing endpoints must
//! retire that identity, even when both catalogue revisions happen to match.

use serde::Deserialize;
use sqlx::PgConnection;
use uuid::Uuid;

use super::catalogue::Scope;
use super::execution_port::work;
use crate::core::store::Invalidation;

#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub(super) enum Choice {
    Embedded { driver_code: String },
    Endpoint { harness_id: Uuid },
}

pub(super) enum Error {
    Forbidden,
    AgentMissing,
    HarnessMissing,
    Disabled,
    InvalidDriver,
    Blocked,
    Conflict,
    Database(sqlx::Error),
}

impl From<sqlx::Error> for Error {
    fn from(error: sqlx::Error) -> Self {
        Self::Database(error)
    }
}

async fn require_idle(db: &mut PgConnection, agent: i32) -> Result<(), Error> {
    if work::harness_blockers(db, agent).await?.is_empty() {
        Ok(())
    } else {
        Err(Error::Blocked)
    }
}

pub(super) async fn select(
    db: &mut PgConnection,
    scope: Scope,
    actor: i32,
    agent: i32,
    choice: Choice,
) -> Result<Vec<Invalidation>, Error> {
    // Lock the catalogue before the agent, as for disabling/removing an
    // endpoint. Delay endpoint errors until management access is confirmed.
    let endpoint = match &choice {
        Choice::Endpoint { harness_id } => sqlx::query_as::<_, (bool, i32)>(
            "SELECT enabled, revision FROM public.harnesses
             WHERE id=$1 AND provider_code='openai_messages' AND driver_code=provider_code
               AND deleted_at IS NULL FOR SHARE",
        )
        .bind(harness_id)
        .fetch_optional(&mut *db)
        .await?,
        Choice::Embedded { .. } => None,
    };
    // FOR UPDATE also fences the FK check on new root Work inserts.
    let previous = sqlx::query_as::<_, (Option<i32>, String)>(
        "SELECT user_id,agent_driver FROM public.agents WHERE id=$1 AND deleted_at IS NULL FOR UPDATE",
    )
    .bind(agent)
    .fetch_optional(&mut *db)
    .await?;
    if !scope.global && previous.as_ref().and_then(|row| row.0) != Some(scope.user_id) {
        return Err(Error::Forbidden);
    }
    let (_, old_driver) = previous.ok_or(Error::AgentMissing)?;
    require_idle(db, agent).await?;
    let (driver, target) = match choice {
        Choice::Embedded { driver_code } => {
            let driver_code = driver_code.trim().to_ascii_lowercase();
            if !matches!(driver_code.as_str(), "internal" | "claude_embedded") {
                return Err(Error::InvalidDriver);
            }
            (driver_code, None)
        }
        Choice::Endpoint { harness_id } => {
            let (enabled, revision) = endpoint.ok_or(Error::HarnessMissing)?;
            if !enabled {
                return Err(Error::Disabled);
            }
            ("openai_messages".to_owned(), Some((harness_id, revision)))
        }
    };
    let current = sqlx::query_scalar::<_, Option<Uuid>>(
        "SELECT harness_id FROM public.agent_harnesses WHERE agent_id=$1 FOR UPDATE",
    )
    .bind(agent)
    .fetch_optional(&mut *db)
    .await?;
    if let Some((id, _)) = target && current == Some(Some(id)) {
        return Ok(Vec::new());
    }
    let mut invalidations = Vec::new();
    if driver != old_driver {
        invalidations.push(Invalidation::listeners(&["agents", "agent_teams", "connections", "connection_params"]));
    }
    if current.flatten().is_some() || target.is_some() {
        invalidations.push(Invalidation::tables(&["harness_execution_configurations", "agents"]));
    }
    if current.is_some() {
        sqlx::query("DELETE FROM public.agent_harnesses WHERE agent_id=$1")
            .bind(agent).execute(&mut *db).await?;
    }
    if let Some((id, revision)) = target {
        let inserted = sqlx::query(
            "INSERT INTO public.agent_harnesses
             (id,agent_id,harness_id,provider_code,lifecycle_status,revision,capabilities)
             VALUES ($1,$2,$3,'openai_messages','ready',$4,'[\"execute\",\"streaming\"]'::jsonb)
             ON CONFLICT (agent_id) DO NOTHING",
        )
        .bind(Uuid::new_v4()).bind(agent).bind(id).bind(revision)
        .execute(&mut *db).await?;
        if inserted.rows_affected() != 1 {
            return Err(Error::Conflict);
        }
    }
    sqlx::query(
        "UPDATE public.agents SET agent_driver=$2, work_harness_id=$3,
             updated_by=$4, updated_at=clock_timestamp() WHERE id=$1",
    )
    .bind(agent).bind(driver).bind(target.map(|(id, _)| id)).bind(actor)
    .execute(db).await?;
    Ok(invalidations)
}

pub(super) async fn remove(
    db: &mut PgConnection,
    actor: i32,
    id: Uuid,
) -> Result<(), Error> {
    sqlx::query_scalar::<_, Uuid>(
        "SELECT id FROM public.harnesses WHERE id=$1 AND deleted_at IS NULL
         AND provider_code='openai_messages' FOR UPDATE",
    )
    .bind(id).fetch_optional(&mut *db).await?.ok_or(Error::HarnessMissing)?;
    check_assignments(db, id, Some(actor)).await?;
    sqlx::query(
        "UPDATE public.harnesses SET deleted_at=clock_timestamp(), deleted_by=$2,
            updated_by=$2, updated_at=clock_timestamp() WHERE id=$1",
    )
    .bind(id).bind(actor).execute(db).await?;
    Ok(())
}

/// Caller holds the endpoint lock. Configuration edits require idle
/// assignments, while disabling or deleting also returns them to Internal.
pub(super) async fn check_assignments(
    db: &mut PgConnection,
    id: Uuid,
    detach_by: Option<i32>,
) -> Result<(), Error> {
    let agents = sqlx::query_scalar::<_, i32>(
        "SELECT a.id FROM public.agents a JOIN public.agent_harnesses h ON h.agent_id=a.id
         WHERE h.harness_id=$1 ORDER BY a.id FOR UPDATE OF a,h",
    )
    .bind(id).fetch_all(&mut *db).await?;
    for agent in &agents {
        require_idle(db, *agent).await?;
    }
    let Some(actor) = detach_by else { return Ok(()) };
    sqlx::query(
        "UPDATE public.agents SET agent_driver='internal', work_harness_id=NULL,
            updated_by=$2, updated_at=clock_timestamp()
         WHERE id=ANY($1) AND deleted_at IS NULL",
    )
    .bind(&agents).bind(actor).execute(&mut *db).await?;
    sqlx::query("DELETE FROM public.agent_harnesses WHERE harness_id=$1")
        .bind(id).execute(&mut *db).await?;
    Ok(())
}
