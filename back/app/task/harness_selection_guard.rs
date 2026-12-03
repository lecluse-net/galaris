//! Task-owned exclusion for a change of an Agent's Harness preference.

use galaris_database::{Error, PgConnection, Row, query, query_scalar};
use serde::Serialize;

#[derive(Serialize)]
struct Blocker {
    id: String,
    label: String,
}

#[derive(Serialize)]
pub struct Blockers {
    paused_tasks: Vec<Blocker>,
    active_count: usize,
    active_tasks: Vec<Blocker>,
}

/// The editor needs the labels and counts of both classes of blockers.
/// The write independently reacquires the Agent and Task fences below.
pub async fn read_blockers(db: &mut PgConnection, agent: i32) -> Result<Blockers, Error> {
    let rows = query(
        "SELECT id::text, label, paused FROM public.tasks
         WHERE agent_id=$1 AND parent_id IS NULL AND deleted_at IS NULL
           AND status NOT IN ('SUCCESS','ERROR')
         ORDER BY updated_at DESC, created_at DESC, id",
    )
    .bind(agent)
    .fetch_all(db)
    .await?;
    let mut paused_tasks = Vec::new();
    let mut active_tasks = Vec::new();
    for row in rows {
        let task = Blocker {
            id: row.try_get("id")?,
            label: row.try_get("label")?,
        };
        if row.try_get("paused")? {
            paused_tasks.push(task);
        } else {
            active_tasks.push(task);
        }
    }
    Ok(Blockers { paused_tasks, active_count: active_tasks.len(), active_tasks })
}

/// The caller owns an Agent row lock (FOR UPDATE), fencing new Task references.
/// A pre-existing root can be retried or restored without changing its Agent FK.
/// Pin those rows as well and refuse concurrent editors without waiting in the
/// reverse order of a Task operation. A lock conflict aborts the caller's write.
pub async fn has_blocker(db: &mut PgConnection, agent: i32) -> Result<bool, Error> {
    let active: bool = query_scalar(
        "SELECT EXISTS(SELECT FROM public.tasks
            WHERE agent_id=$1 AND parent_id IS NULL AND deleted_at IS NULL
              AND status NOT IN ('SUCCESS','ERROR'))",
    )
    .bind(agent)
    .fetch_one(&mut *db)
    .await?;
    if active {
        return Ok(true);
    }

    // The aggregate consumes the entire fenced set, including terminal and
    // archived roots. Recheck after acquiring the locks in case one reopened
    // between the initial indexed check and this statement.
    query_scalar(
        "WITH pinned AS MATERIALIZED (
            SELECT status,deleted_at FROM public.tasks
            WHERE agent_id=$1 AND parent_id IS NULL ORDER BY id FOR SHARE NOWAIT
         )
         SELECT coalesce(bool_or(deleted_at IS NULL AND status NOT IN ('SUCCESS','ERROR')), false)
         FROM pinned",
    )
    .bind(agent)
    .fetch_one(db)
    .await
}
