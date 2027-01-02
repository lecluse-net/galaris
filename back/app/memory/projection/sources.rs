//! Claim and apply one committed canonical source under the same transaction.
//! There is no provider I/O. A crash releases all writes including the claim.
use std::time::Duration;

use serde_json::{Value, json};
use sqlx::{Acquire, PgConnection, PgPool};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    app::{
        agent,
        memory::{
            forgetting::{Projection, inventory_storage},
            legacy_cleanup, managed_cleanup, realtime,
            topic_projection::{ManagedHtml, ProjectionError, persist_html},
        },
    },
    core::util::safe_text,
};
pub(in crate::app::memory) mod process;
mod render;
pub(in crate::app::memory) mod rebuild;
pub(in crate::app::memory) use rebuild::rebuild;

struct Draft {
    title: String,
    content: (String, String),
    keywords: Vec<String>,
    metadata: Value,
}

struct Source {
    kind: &'static str,
    reference: String,
    owner: i32,
    pointer: Option<Uuid>,
}
impl Source {
    async fn persist(&self, db: &mut PgConnection, draft: Draft, recreate: bool) -> Result<Uuid, ProjectionError> {
        let title = draft.title.chars().take(500).collect::<String>();
        if !safe_text(&title)
            || !safe_text(&draft.metadata.to_string())
            || draft.keywords.iter().any(|k| !safe_text(k))
        {
            return Err(ProjectionError::Conflict);
        }
        if recreate {
            self.retire(db).await?;
        }
        let item = persist_html(
            db,
            ManagedHtml {
                kind: self.kind,
                reference: &self.reference,
                owner: Some(self.owner),
                author: None,
                topic: None,
                current: if recreate { None } else { self.pointer },
                title: &title,
                html: &draft.content.0,
                search_text: &draft.content.1,
                keywords: &draft.keywords,
                metadata: draft.metadata,
                filename: match self.kind {
                    "process_definition" | "process_run" => format!("{}.html", self.reference.replace([':', '_'], "-")),
                    _ => format!("{}.html", self.reference.replace(':', "-")),
                },
            },
        )
        .await?;
        if self.pointer != Some(item) {
            realtime::invalidate_agent(db, self.owner).await?;
        }
        Ok(item)
    }

    async fn retire(&self, db: &mut PgConnection) -> Result<(), ProjectionError> {
        let rows: Vec<(Uuid, bool, String)> = sqlx::query_as(
            "SELECT id,coalesce(source_managed AND read_only AND node_kind='memory'
                   AND managed_source_kind=$1 AND managed_source_ref=$2 AND topic_id IS NULL
                   AND owner_agent_id=$3 AND owner_user_id IS NULL,false),content_hash
             FROM public.memory_items WHERE (managed_source_kind=$1 AND managed_source_ref=$2) OR id=$4
             ORDER BY id FOR UPDATE",
        )
        .bind(self.kind)
        .bind(&self.reference)
        .bind(self.owner)
        .bind(self.pointer)
        .fetch_all(&mut *db)
        .await?;
        let [(item, true, hash)] = rows.as_slice() else {
            return if rows.is_empty() && self.pointer.is_none() {
                Ok(())
            } else {
                Err(ProjectionError::Conflict)
            };
        };
        let (_, files) = inventory_storage(db, *item, &[], Projection::PrivateHtml)
            .await
            .map_err(|_| ProjectionError::Conflict)?;
        legacy_cleanup::enqueue(db, &files.legacy).await?;
        managed_cleanup::enqueue(db, &files.managed).await?;
        sqlx::query(
            "UPDATE public.memory_candidates SET title='Forgotten memory',content='[forgotten]',
            keywords='[]',status='rejected',metadata=$2 WHERE target_item_id=$1",
        )
        .bind(item)
        .bind(json!({"forget_kind":"retention","forgotten_content_hash":hash}))
        .execute(&mut *db)
        .await?;
        sqlx::query("DELETE FROM public.memory_items WHERE id=$1")
            .bind(item)
            .execute(&mut *db)
            .await?;
        realtime::invalidate_agent(db, self.owner).await?;
        Ok(())
    }
}

pub(in crate::app::memory) async fn sync(db: &mut PgConnection, payload: &Value, recreate: bool) -> Result<(), ProjectionError> {
    let id = payload["source_id"].as_str().ok_or(ProjectionError::Conflict)?;
    match payload["source_kind"].as_str() {
        Some("agent") => {
            let owner = id
                .parse::<i32>()
                .ok()
                .filter(|v| *v > 0)
                .ok_or(ProjectionError::Conflict)?;
            let Some((pointer, retired, data)) = agent::memory_source::profile(db, owner).await? else {
                return Ok(());
            };
            let source = Source {
                kind: "agent",
                reference: format!("agent:{owner}"),
                owner,
                pointer,
            };
            // Re-read the canonical state even for an old deletion request.
            let item = if retired {
                source.retire(db).await?;
                None
            } else {
                Some(source.persist(db, render::profile(owner, &data)?, recreate).await?)
            };
            agent::memory_source::attach(db, owner, item).await?;
            Ok(())
        }
        Some("goal") => sync_goal(db, Uuid::parse_str(id).map_err(|_| ProjectionError::Conflict)?, recreate).await,
        _ => Err(ProjectionError::Conflict),
    }
}

async fn sync_goal(db: &mut PgConnection, id: Uuid, recreate: bool) -> Result<(), ProjectionError> {
    #[cfg(test)]
    crate::bind_goal_source();
    let goals = crate::app::memory::goal_source::GOALS.get().expect("Goal source bound at startup");
    let Some((owner, pointer, retired, data)) = (goals.detail)(db, id).await? else {
        return Ok(());
    };
    let source = Source {
        kind: "goal",
        reference: format!("goal:{id}"),
        owner,
        pointer,
    };
    let cycle_source = |cycle: Uuid, pointer| Source {
        kind: "goal_cycle",
        reference: format!("goal-cycle:{cycle}"),
        owner,
        pointer,
    };
    if !retired && data["tracking"].is_null() {
        return Err(ProjectionError::Conflict);
    }
    let keep = if retired {
        Vec::new()
    } else {
        (goals.cycle_ids)(db, id).await?
    };
    loop {
        let rows = (goals.outside)(db, id, &keep).await?;
        if rows.is_empty() {
            break;
        }
        for (cycle, pointer) in rows {
            cycle_source(cycle, Some(pointer)).retire(db).await?;
        }
    }
    if retired {
        source.retire(db).await?;
        (goals.attach)(db, id, None).await?;
        return Ok(());
    }
    let parent = source.persist(db, render::goal(owner, &data)?, recreate).await?;
    (goals.attach)(db, id, Some(parent)).await?;
    // Reports can contain large summaries. Retain a small batch while each
    // item is reconciled, then persist only the resulting identifiers.
    let mut pointers = Vec::new();
    let mut children = Vec::with_capacity(keep.len());
    for batch in keep.rchunks(goals.cycle_batch_size) {
        let reports = (goals.cycles)(db, id, batch, owner).await?;
        for (cycle, pointer, report) in reports {
            let child = cycle_source(cycle, pointer)
                .persist(db, render::cycle(owner, &data, &report)?, recreate)
                .await?;
            if pointer != Some(child) {
                pointers.push((cycle, child));
            }
            children.push(child);
        }
    }
    if !pointers.is_empty() {
        (goals.attach_cycles)(db, id, &pointers).await?;
    }
    if !children.is_empty() {
        // Remove retired relations first. A soft-deleted pair can share the
        // new link's unique key and must be absent when the insert runs.
        sqlx::query(
            "DELETE FROM public.memory_links WHERE source_item_id=ANY($1) AND relation_type='cycle_of'
                       AND (target_item_id<>$2 OR deleted_at IS NOT NULL)",
        )
        .bind(&children)
        .bind(parent)
        .execute(&mut *db)
        .await?;
        sqlx::query(
            "INSERT INTO public.memory_links(id,source_item_id,target_item_id,relation_type,
                projection_key,projection_version,metadata)
             SELECT gen_random_uuid(),child,$2,'cycle_of','goal.cycle_membership',1,
                    jsonb_build_object('managed_projection',true)
             FROM unnest($1::uuid[]) AS entries(child)
             WHERE NOT EXISTS (SELECT FROM public.memory_links
                 WHERE source_item_id=child AND target_item_id=$2 AND relation_type='cycle_of')",
        )
        .bind(children)
        .bind(parent)
        .execute(&mut *db)
        .await?;
    }
    Ok(())
}

pub(in crate::app::memory) async fn tick(
    pool: &PgPool,
    target: Option<Uuid>,
) -> Result<Duration, sqlx::Error> {
    let (idle, max) = super::super::indexing::automation_limits(pool).await?;
    let mut db = pool.begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ").await?;
    let next: Option<(Uuid, Value, i32, bool)> = sqlx::query_as(
        "SELECT id,payload,attempts,status='running' FROM public.memory_automation_jobs
         WHERE kind='source_projection' AND payload->>'source_kind' IN ('agent','goal')
          AND coalesce(payload->>'action','upsert') IN ('upsert','delete')
          AND ($1::uuid IS NULL OR id=$1)
          AND ((status='pending' AND available_at<=now() AND attempts<$2)
              OR (status='running' AND locked_at < now()-interval '5 minutes'))
         ORDER BY available_at,created_at,id FOR UPDATE SKIP LOCKED LIMIT 1",
    )
    .bind(target)
    .bind(max)
    .fetch_optional(&mut *db)
    .await?;
    let Some((id, payload, attempts, reclaimed)) = next else {
        db.rollback().await?;
        return Ok(idle);
    };
    let limit = if attempts > 0 {
        let current = super::super::indexing::attempt_limit(&mut db).await?;
        if !reclaimed && attempts >= current {
            db.rollback().await?;
            crate::core::params::invalidate(pool);
            return Ok(Duration::ZERO);
        }
        Some(current)
    } else {
        None
    };
    let mut changes = db.begin().await?;
    let (status, diagnostic) = match sync(&mut changes, &payload, false).await {
        Ok(()) => {
            changes.commit().await?;
            ("success", None)
        }
        Err(error) => {
            changes.rollback().await?;
            let max = match limit {
                Some(limit) => limit,
                None => super::super::indexing::attempt_limit(&mut db).await?,
            };
            let reason = match error {
                ProjectionError::Conflict => "Invalid source projection",
                ProjectionError::Storage(e) => {
                    tracing::warn!(job=%id,code=?e.as_database_error().and_then(|d|d.code()),"Memory projection database operation failed");
                    "Source projection database operation failed"
                }
            };
            (
                if attempts >= max - 1 { "error" } else { "pending" },
                Some(reason),
            )
        }
    };
    sqlx::query(
        "UPDATE public.memory_automation_jobs SET status=$2,attempts=attempts+1,locked_at=NULL,last_error=$3,
       available_at=now()+$4::integer*interval '1 second',updated_at=now() WHERE id=$1",
    )
    .bind(id)
    .bind(status)
    .bind(diagnostic)
    .bind(1_i32 << attempts.clamp(0, 8))
    .execute(&mut *db)
    .await?;
    db.commit().await?;
    Ok(Duration::ZERO)
}

pub(in crate::app::memory) async fn serve(pool: &PgPool, shutdown: &CancellationToken) {
    let mut clock = crate::app::signals::MEMORY_SOURCE.clock(Duration::from_secs(5));
    clock.tick().await;
    loop {
        let wait = tokio::select! {
            biased;
            _=shutdown.cancelled()=>break,
            result=tick(pool,None)=>result.map_err(|error|{
                if error.as_database_error().and_then(|e|e.code()).as_deref()!=Some("42P01"){
                    tracing::warn!("Memory projection queue unavailable");
                }
                Duration::from_secs(5)
            })
        };
        let sleep = async {
            match wait {
                Ok(poll) => super::super::indexing::wait_for_jobs(
                    pool, &mut clock, &["source_projection"], poll,
                ).await,
                Err(delay) => tokio::time::sleep(delay).await,
            }
        };
        tokio::select! { _ = shutdown.cancelled() => break, _ = sleep => {} }
    }
}
