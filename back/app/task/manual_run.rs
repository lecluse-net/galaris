//! Standalone manual RUN wakes the actual scheduler without inventing a
//! reservation or preempting a transport that cannot be replayed safely.

use galaris_database::{Error, PgConnection, Postgres, Row, Transaction, query, query_scalar};
use serde_json::Value;

use crate::{
    recent_read::{PUBLIC_FIELDS, project_row},
    scheduler_storage, standalone_execution, tree_control,
};

pub enum Admission {
    Ready { requester: i32, task: Value },
    NotFound,
    Terminal(String),
    UserHeld,
    SchedulerDisabled,
    Unsupported,
    AgentBusy,
}

pub async fn prepare(
    tx: &mut Transaction<'_, Postgres>,
    actor: i32,
    global: bool,
    id: &str,
    scheduler: bool,
) -> Result<Admission, Error> {
    let row = query(
        "SELECT t.agent_id, t.status::text AS phase,
                coalesce(t.data->'pause_reasons' @> '[\"user\"]'::jsonb,false) AS user_hold
           FROM public.tasks t
          WHERE t.id=$1::text::uuid AND t.deleted_at IS NULL AND t.agent_id IS NOT NULL
            AND ($3 OR EXISTS (
                SELECT 1 FROM public.agents a WHERE a.id=t.agent_id AND a.user_id=$2 AND a.deleted_at IS NULL
            )) FOR NO KEY UPDATE OF t",
    ).bind(id).bind(actor).bind(global).fetch_optional(&mut **tx).await?;
    let Some(row) = row else {
        return Ok(Admission::NotFound);
    };
    let agent: i32 = row.try_get("agent_id")?;
    if !global && query_scalar::<_, i32>(
        "SELECT id FROM public.agents WHERE id=$1 AND user_id=$2 AND deleted_at IS NULL FOR SHARE",
    ).bind(agent).bind(actor).fetch_optional(&mut **tx).await?.is_none() {
        return Ok(Admission::NotFound);
    }
    let phase: String = row.try_get("phase")?;
    if matches!(phase.as_str(), "SUCCESS" | "ERROR") {
        return Ok(Admission::Terminal(phase));
    }
    if row.try_get::<bool, _>("user_hold")? {
        return Ok(Admission::UserHeld);
    }
    if !scheduler {
        return Ok(Admission::SchedulerDisabled);
    }

    // The historical endpoint clears internal holds and asks the running
    // scheduler to preempt siblings. Neither is safe for an unqualified
    // standalone cohort (one physical slot, no replay of unknown effects).
    let Some(requester) = standalone_execution::interactive_candidate(tx, id).await? else {
        return Ok(Admission::Unsupported);
    };
    if !scheduler_storage::lock_standalone_agent(tx, agent, id).await? {
        return Ok(Admission::AgentBusy);
    }
    let sql =
        format!("SELECT {PUBLIC_FIELDS} FROM public.tasks AS task WHERE task.id=$1::text::uuid");
    let row = query(&sql).bind(id).fetch_one(&mut **tx).await?;
    Ok(Admission::Ready {
        requester,
        task: project_row(row)?,
    })
}

/// A notification wakes the real scheduler only after the grant/scope
/// transaction commits. Normal scanning remains the lost-notify backstop.
pub async fn wake(db: &mut PgConnection, id: &str) -> Result<(), Error> {
    tree_control::wake(db, &format!("resume:{id}")).await
}
