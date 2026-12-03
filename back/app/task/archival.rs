//! Terminal Task archival and the historical live-only restore contract.

use std::collections::{BTreeMap, BTreeSet};
use std::{future::Future, pin::Pin};

use galaris_database::{
    Error, PgConnection, PgRow, Postgres, Row, Transaction, query, query_scalar,
};
use galaris_user::access::AccessIdentity;
use serde_json::{Value, json};

use crate::recent_read::{self, PUBLIC_FIELDS, can_manage_all, project_row};
use crate::{
    archive_stop::{self, STATE, Target},
    archive_transport::{self, StopReceipt, Transport},
    process_await_retirement,
};

pub const CHANNEL: &str = "galaris_task_archival";

#[derive(Clone, Copy)]
pub struct Actor {
    pub user: i32,
    pub global: bool,
}

pub enum Rejection {
    NotFound,
    RequiresTermination,
    Database(Error),
}

pub enum Outcome {
    Archived,
    WaitingForTransport(Vec<StopReceipt>),
}

/// Application composition closes cycles and stages their observers in the
/// same commit, without creating a Task dependency on the Goal/Memory owners.
pub type ForcedCycles = for<'a> fn(
    &'a mut PgConnection,
    &'a [String],
    i32,
) -> Pin<Box<dyn Future<Output = Result<(), Error>> + Send + 'a>>;

impl From<Error> for Rejection {
    fn from(error: Error) -> Self {
        Self::Database(error)
    }
}

/// Compatibility with the legacy history boundary. A normal archive doesn't
/// change updated_by and keeps an existing updated_at. The mapped onupdate
/// default still fills it when the Task had never previously been edited.
pub async fn archive(
    tx: &mut Transaction<'_, Postgres>,
    identity: &AccessIdentity,
    global: bool,
    id: &str,
    reason: &str,
    close_cycles: ForcedCycles,
) -> Result<Outcome, Rejection> {
    let actor = Actor {
        user: identity.user_id,
        global,
    };
    let root = lock_root(tx, actor, id, true).await?;
    let agent: i32 = root.try_get("agent_id")?;
    let (order, preparation, mut targets) = lock_subtree(tx, id, agent).await?;
    targets.insert(id.to_owned(), Target::from_row(&root)?);
    let mut forced = Vec::new();
    let mut transport = Vec::new();
    for task in preparation.iter().map(|task| &targets[task]) {
        if task.needs_stop() {
            match archive_stop::stop_transport(tx, task).await? {
                Transport::Closed => (),
                Transport::Supported { attempt, run } => transport.push((task, attempt, run)),
                Transport::Unsupported => return Err(Rejection::RequiresTermination),
            }
            forced.push(task.id.clone());
        }
    }
    if !transport.is_empty() {
        let owns = query_scalar::<_, i32>(
            "SELECT id FROM public.agents WHERE id=$1 AND user_id=$2 AND deleted_at IS NULL FOR SHARE NOWAIT",
        ).bind(agent).bind(actor.user).fetch_optional(&mut **tx).await?.is_some();
        let mut receipts = Vec::with_capacity(transport.len());
        for (task, attempt, run) in transport {
            let lease = task
                .lease
                .as_deref()
                .ok_or_else(|| Error::Protocol("archive transport lacks a Task lease".into()))?;
            receipts.push(
                archive_transport::request(tx, &task.id, attempt, &run, lease, identity, !owns)
                    .await?,
            );
        }
        return Ok(Outcome::WaitingForTransport(receipts));
    }
    for task in &forced {
        archive_stop::stop(tx, &targets[task], actor.user, reason).await?;
        notify(tx, "stop", task).await?;
    }
    close_cycles(tx, &forced, actor.user).await?;
    galaris_llm::task_archival::cancel_task_traces(tx, &order, actor.user).await?;
    for task in &order {
        let changed = query(
            "UPDATE public.tasks SET deleted_at = transaction_timestamp(), deleted_by = $2,
                 revision = revision + 1, updated_at = coalesce(updated_at, transaction_timestamp()),
                 data = CASE WHEN jsonb_typeof(data->'retention_reasons') = 'array'
                                 AND data->'retention_reasons' <> '[]'::jsonb
                             THEN nullif(data - 'retention_reasons','{}'::jsonb) ELSE data END
              WHERE id = $1::text::uuid AND deleted_at IS NULL",
        )
        .bind(task)
        .bind(actor.user)
        .execute(&mut **tx)
        .await?;
        if changed.rows_affected() != 1 {
            return Err(Error::Protocol("Task archival lost a locked descendant".into()).into());
        }
    }
    // Archived sources must not contribute themselves to a live parent's
    // aggregation. This is the same visibility boundary as Python's
    // post-archive terminal observer, while preserving atomic SQL effects.
    for task in forced
        .iter()
        .map(|task| &targets[task])
        .filter(|task| task.active)
    {
        let changed = process_await_retirement::after_archived_peer(tx, task, actor.user).await?;
        for id in changed {
            notify(tx, "update", &id).await?;
        }
    }
    for task in order {
        notify(tx, "delete", &task).await?;
    }
    Ok(Outcome::Archived)
}

/// The legacy ORM endpoint selects only live rows. It cannot restore an
/// archive or its descendants and does not reopen execution. On a live Task
/// the normal history hook records a changed updater, if any.
pub async fn restore_live(
    db: &mut PgConnection,
    actor: Actor,
    id: &str,
) -> Result<Value, Rejection> {
    lock_root(db, actor, id, false).await?;
    query(
        "UPDATE public.tasks SET deleted_by = NULL, revision = revision + 1,
            updated_at = transaction_timestamp(), updated_by = $2
         WHERE id = $1::text::uuid AND deleted_at IS NULL
           AND (deleted_by IS NOT NULL OR updated_by IS DISTINCT FROM $2)",
    )
    .bind(id)
    .bind(actor.user)
    .execute(&mut *db)
    .await?;
    let sql =
        format!("SELECT {PUBLIC_FIELDS} FROM public.tasks AS task WHERE task.id = $1::text::uuid");
    let row = query(&sql).bind(id).fetch_one(&mut *db).await?;
    let task = project_row(row)?;
    notify(db, "restore", id).await?;
    Ok(task)
}

async fn lock_root(
    db: &mut PgConnection,
    actor: Actor,
    id: &str,
    require_agent: bool,
) -> Result<PgRow, Rejection> {
    let sql = format!(
        "SELECT task.id::text, task.agent_id, {STATE}
         FROM public.tasks AS task
         WHERE task.id = $1::text::uuid AND task.deleted_at IS NULL
           AND (NOT $4 OR task.agent_id IS NOT NULL)
           AND ($3 OR EXISTS (
               SELECT 1 FROM public.agents AS manager
               WHERE manager.id = task.agent_id AND manager.user_id = $2 AND manager.deleted_at IS NULL
           )) FOR UPDATE OF task NOWAIT"
    );
    let root = query(&sql)
        .bind(id)
        .bind(actor.user)
        .bind(actor.global)
        .bind(require_agent)
        .fetch_optional(&mut *db)
        .await?
        .ok_or(Rejection::NotFound)?;
    if !actor.global {
        // Re-evaluate the mutable owning Agent under a lock. A transfer or
        // archive cannot race the already-locked Task into a foreign scope.
        let manager = query_scalar::<_, i32>(
            "SELECT id FROM public.agents WHERE id = $1 AND user_id = $2 AND deleted_at IS NULL
             FOR SHARE NOWAIT",
        )
        .bind(root.try_get::<Option<i32>, _>("agent_id")?)
        .bind(actor.user)
        .fetch_optional(db)
        .await?;
        if manager.is_none() {
            return Err(Rejection::NotFound);
        }
    }
    Ok(root)
}

async fn lock_subtree(
    db: &mut PgConnection,
    root: &str,
    agent: i32,
) -> Result<(Vec<String>, Vec<String>, BTreeMap<String, Target>), Rejection> {
    let sql = format!(
        "SELECT task.id::text, {STATE}
         FROM public.tasks AS task
         WHERE task.parent_id = ANY($1::text[]::uuid[]) AND task.deleted_at IS NULL AND task.agent_id = $2
         ORDER BY task.created_at, task.id FOR UPDATE OF task NOWAIT"
    );
    let mut branch = vec![root.to_owned()];
    let mut seen = BTreeSet::from([root.to_owned()]);
    let mut by_parent = BTreeMap::<String, Vec<String>>::new();
    let mut targets = BTreeMap::new();
    // Lock each parent before reading the next level. A new child must first
    // lock its parent for the foreign key. Never look beyond another Agent or
    // an archived Task, and use seen to terminate on a historical cycle.
    while !branch.is_empty() {
        let rows = query(&sql)
            .bind(&branch)
            .bind(agent)
            .fetch_all(&mut *db)
            .await?;
        branch.clear();
        for row in rows {
            let id: String = row.try_get("id")?;
            if !seen.insert(id.clone()) {
                continue;
            }
            let parent: String = row.try_get("parent_id")?;
            by_parent.entry(parent).or_default().push(id.clone());
            targets.insert(id.clone(), Target::from_row(&row)?);
            branch.push(id);
        }
    }
    // DFS postorder matching the legacy sequence (oldest sibling first).
    let mut pending = vec![(root.to_owned(), false)];
    let mut ordered = Vec::with_capacity(seen.len());
    let mut preparation = Vec::with_capacity(seen.len());
    while let Some((id, visit_again)) = pending.pop() {
        if visit_again {
            ordered.push(id);
        } else {
            let children = by_parent.remove(&id).unwrap_or_default();
            preparation.push(id.clone());
            pending.push((id, true));
            pending.extend(children.into_iter().rev().map(|child| (child, false)));
        }
    }
    Ok((ordered, preparation, targets))
}

async fn notify(db: &mut PgConnection, action: &str, id: &str) -> Result<(), Error> {
    query("SELECT pg_catalog.pg_notify($1, $2)")
        .bind(CHANNEL)
        .bind(format!("{action}:{id}"))
        .execute(db)
        .await?;
    Ok(())
}

/// Resolve an archived Task's minimal legacy Socket payload only in the
/// recipient's current management scope. Never re-send its archival notice
/// after a successful restore or disclose additional Task data.
pub async fn deleted_projection(
    db: &mut PgConnection,
    user: i32,
    codes: &[String],
    id: &str,
) -> Result<Option<Value>, Error> {
    let agent = query_scalar::<_, i32>(
        "SELECT task.agent_id FROM public.tasks AS task
         WHERE task.id = $1::text::uuid AND task.deleted_at IS NOT NULL AND task.agent_id IS NOT NULL
           AND ($3 OR EXISTS (
               SELECT 1 FROM public.agents AS manager
               WHERE manager.id = task.agent_id AND manager.user_id = $2 AND manager.deleted_at IS NULL
           ))",
    )
    .bind(id)
    .bind(user)
    .bind(can_manage_all(codes))
    .fetch_optional(db)
    .await?;
    Ok(agent.map(|agent| json!({"id": id, "agent_id": agent})))
}

/// An unassigned Task can be returned by global HTTP restore, but it never
/// has a Socket audience. The standard authorized detail projection agrees.
pub async fn restored_projection(
    db: &mut PgConnection,
    user: i32,
    codes: &[String],
    id: &str,
) -> Result<Option<Value>, Error> {
    recent_read::detail(db, user, codes, id).await
}

/// A stop wakeup and its delete wakeup share a commit. Rebuild the public
/// terminal Task projection without presenting archival audit fields as a Task
/// update, and without relying on the historical recipient's authority.
pub async fn stopped_projection(
    db: &mut PgConnection,
    user: i32,
    codes: &[String],
    id: &str,
) -> Result<Option<Value>, Error> {
    let sql = format!(
        "SELECT {PUBLIC_FIELDS} FROM public.tasks AS task
          WHERE task.id=$1::text::uuid AND task.deleted_at IS NOT NULL AND task.agent_id IS NOT NULL
            AND task.status IN ('SUCCESS','ERROR') AND task.lease_token IS NULL
            AND ($3 OR EXISTS (
                SELECT 1 FROM public.agents AS manager
                 WHERE manager.id=task.agent_id AND manager.user_id=$2 AND manager.deleted_at IS NULL
            ))"
    );
    let row = query(&sql)
        .bind(id)
        .bind(user)
        .bind(can_manage_all(codes))
        .fetch_optional(db)
        .await?;
    let Some(row) = row else { return Ok(None) };
    let mut task = project_row(row)?;
    task["deleted_by"] = Value::Null;
    if let Some(revision) = task["revision"].as_i64() {
        task["revision"] = json!(revision.saturating_sub(1));
    }
    Ok(Some(task))
}
