//! Soft deletion keeps audit and accounting rows attached to their Work.
use std::collections::HashSet;

use serde_json::{Value, json};
use sqlx::{PgConnection, Postgres, Transaction};
use uuid::Uuid;

use crate::core::websocket;

use super::{
    native_plan,
    native_read::Scope,
    native_text::{LaunchError, WORKER},
};

/// Goal already locked its Goal and cycle. Automated decisions must match
/// their source revision. A manual stop after a failed judgement targets the
/// latest revision, still leaving any running Work in charge of its cycle.
pub(crate) async fn release_goal_judgement_for_terminal_work(
    db: &mut PgConnection,
    work_id: Uuid,
    expected_revision: Option<i32>,
) -> Result<Option<f64>, sqlx::Error> {
    let Some((cost, reasons, true)): Option<(f64, Option<Value>, bool)> = sqlx::query_as(
        "SELECT cost,data->'retention_reasons',
                status IN ('SUCCESS','ERROR') AND lease_token IS NULL
         FROM public.work WHERE id=$1 AND ($2::integer IS NULL OR revision=$2)
         FOR NO KEY UPDATE",
    )
    .bind(work_id)
    .bind(expected_revision)
    .fetch_optional(&mut *db)
    .await?
    else {
        return Ok(None);
    };
    if let Some(Value::Array(mut reasons)) = reasons {
        let before = reasons.len();
        reasons.retain(|reason| reason.as_str() != Some("goal_judgement"));
        if reasons.len() != before {
            sqlx::query(
                "UPDATE public.work
                 SET data=CASE WHEN $2='[]'::jsonb THEN NULLIF(data-'retention_reasons','{}'::jsonb)
                               ELSE jsonb_set(data,'{retention_reasons}',$2) END,
                     revision=revision+1,updated_at=clock_timestamp()
                 WHERE id=$1",
            )
            .bind(work_id)
            .bind(Value::Array(reasons))
            .execute(db)
            .await?;
        }
    }
    Ok(Some(cost))
}

/// Purge completed, unretained Work, including archived rows. Exclude active
/// dependencies and paid history from a still-open lineage before deleting.
pub(super) async fn purge(
    tx: &mut Transaction<'_, Postgres>,
    scope: Scope,
) -> Result<u64, sqlx::Error> {
    let removed = sqlx::query(
        r#"WITH RECURSIVE live_paths(id,parent,goal) AS (
            SELECT id,coalesce(parent_id,source_work_id),goal_id FROM public.work
            WHERE deleted_at IS NULL AND (status NOT IN ('SUCCESS','ERROR') OR lease_token IS NOT NULL)
            UNION
            SELECT w.id,coalesce(w.parent_id,w.source_work_id),w.goal_id
            FROM public.work w JOIN live_paths p ON w.id=p.parent
        ), live_lineage(id) AS (
            SELECT w.id FROM public.work w WHERE EXISTS (
                SELECT FROM live_paths p WHERE (p.parent IS NULL AND p.id=w.id) OR p.goal=w.goal_id
            )
            UNION
            SELECT w.id FROM public.work w JOIN live_lineage p
              ON w.parent_id=p.id OR (w.parent_id IS NULL AND w.source_work_id=p.id)
        ), charged_paths(id,parent) AS (
            SELECT w.id,coalesce(w.parent_id,w.source_work_id)
            FROM live_lineage l JOIN public.work w ON w.id=l.id
            WHERE EXISTS (SELECT FROM public.llm_calls c WHERE c.work_id=w.id)
            UNION
            SELECT w.id,coalesce(w.parent_id,w.source_work_id)
            FROM public.work w JOIN charged_paths p ON w.id=p.parent
        ), candidates AS MATERIALIZED (
            SELECT w.id FROM public.work w
            JOIN public.agents agent ON agent.id=w.agent_id AND agent.deleted_at IS NULL
            WHERE ($1 OR agent.user_id=$2) AND w.status='SUCCESS'
              AND w.lease_token IS NULL AND NOT w.cancel_requested
              AND NOT (CASE WHEN jsonb_typeof(w.data->'retention_reasons')='array'
                THEN jsonb_array_length(w.data->'retention_reasons')>0 ELSE false END)
              AND NOT EXISTS (SELECT FROM live_paths p WHERE p.id=w.id)
              AND NOT EXISTS (SELECT FROM charged_paths p WHERE p.id=w.id)
              AND NOT EXISTS (SELECT FROM public.work_attempts a WHERE a.work_id=w.id AND a.status='CLAIMED' AND a.finished_at IS NULL)
              AND NOT EXISTS (SELECT FROM public.conversation_work_links l WHERE l.work_id=w.id
                        AND l.notification_state NOT IN ('DELIVERED','SKIPPED'))
              AND NOT EXISTS (SELECT FROM public.process_node_attempts p WHERE p.work_id=w.id)
              AND NOT EXISTS (
                SELECT FROM public.work root JOIN public.work_attempts a ON a.work_id=root.id
                WHERE root.id=w.parent_id AND root.parent_id IS NULL AND root.status='PLAN'
                  AND root.lease_owner=$3 AND root.plan IS NOT NULL AND root.deleted_at IS NULL
                  AND a.worker_id=$3 AND a.phase='PLAN' AND a.status='SUCCESS' AND a.finished_at IS NOT NULL
                  AND a.data#>>'{native_plan_publication,schema_version}'=$4
                  AND coalesce(a.data#>>'{native_plan_publication,evidence,work_id}',
                               a.data#>>'{native_plan_publication,evidence,task_id}')=root.id::text
                  AND a.data#>'{native_plan_publication,evidence,attempt_id}'=to_jsonb(a.id)
                  AND a.data#>'{native_plan_publication,evidence,lease_token}'=to_jsonb(a.lease_token)
                  AND a.data#>'{native_plan_publication,evidence,run_id}'=a.data#>'{agent_run,request_run_id}'
                  AND a.data#>'{native_plan_publication,evidence,inference_id}'=a.data#>'{agent_run,planning_inference_id}'
                  AND coalesce(a.data#>>'{agent_run,work_step}',a.data#>>'{agent_run,task_step}')='planning'
                  AND a.data#>'{native_plan_publication,children}' @> jsonb_build_array(w.id)
              )
            ORDER BY w.id FOR UPDATE OF w FOR SHARE OF agent
        ), blocked(id) AS (
            -- Work ancestry FKs never detach surviving rows. A kept child,
            -- including one outside the actor's scope, keeps both its links.
            SELECT c.id FROM candidates c JOIN public.work ref ON c.id=ref.parent_id OR c.id=ref.source_work_id
            WHERE NOT EXISTS (SELECT FROM candidates child WHERE child.id=ref.id)
            UNION
            SELECT c.id FROM blocked b JOIN public.work retained ON retained.id=b.id
            JOIN candidates c ON c.id=retained.parent_id OR c.id=retained.source_work_id
        )
        DELETE FROM public.work w USING candidates WHERE w.id=candidates.id
          AND NOT EXISTS (SELECT FROM blocked WHERE blocked.id=w.id)"#,
    )
    .bind(scope.global)
    .bind(scope.user)
    .bind(WORKER)
    .bind(native_plan::RECEIPT_VERSION)
    .execute(&mut **tx)
    .await?
    .rows_affected();
    websocket::notify(tx, "task.cleanup", None, json!({})).await?;
    Ok(removed)
}

pub(super) async fn restore(
    tx: &mut Transaction<'_, Postgres>,
    scope: Scope,
    id: Uuid,
) -> Result<(), LaunchError> {
    let restored = sqlx::query_scalar::<_, bool>(
        "SELECT w.deleted_at IS NOT NULL FROM public.work w
         JOIN public.agents a ON a.id=w.agent_id AND a.deleted_at IS NULL
         WHERE w.id=$1 AND ($2 OR a.user_id=$3) FOR NO KEY UPDATE OF w FOR SHARE OF a",
    )
    .bind(id)
    .bind(scope.global)
    .bind(scope.user)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(LaunchError::NotFound)?;
    if restored {
        let queued_chat: bool = sqlx::query_scalar(
            "UPDATE public.work SET deleted_at=NULL,deleted_by=NULL,
            updated_at=clock_timestamp(),updated_by=$2,revision=revision+1 WHERE id=$1
            RETURNING status='CREATE' AND attempt_count=0 AND NOT paused
              AND messenger_connection_id IS NOT NULL AND lease_token IS NULL
              AND next_attempt_at IS NULL AND NOT cancel_requested",
        )
        .bind(id)
        .bind(scope.user)
        .fetch_one(&mut **tx)
        .await?;
        if queued_chat {
            super::control::publish_with_wake(tx, id, "task.restore", "chat_work.wake").await?;
        } else {
            websocket::notify(tx, "task.restore", None, json!({"id":id})).await?;
        }
    }
    Ok(())
}

pub(super) async fn deletion_tree(
    tx: &mut Transaction<'_, Postgres>,
    scope: Scope,
    id: Uuid,
) -> Result<Vec<Uuid>, LaunchError> {
    let agent = sqlx::query_scalar::<_, i32>(
        "SELECT w.agent_id FROM public.work w JOIN public.agents a ON a.id=w.agent_id AND a.deleted_at IS NULL
         WHERE w.id=$1 AND w.deleted_at IS NULL AND ($2 OR a.user_id=$3)
         FOR UPDATE OF w FOR SHARE OF a",
    ).bind(id).bind(scope.global).bind(scope.user).fetch_optional(&mut **tx).await?
        .ok_or(LaunchError::NotFound)?;
    let mut pending = vec![id];
    let mut descendants = Vec::new();
    let mut seen = HashSet::new();
    while !pending.is_empty() {
        if pending.iter().any(|work| !seen.insert(*work)) {
            return Err(LaunchError::Conflict);
        }
        // Every parent in this level is locked FOR UPDATE before looking
        // for its children. The FK prevents insertions behind the scan.
        let children = sqlx::query_scalar::<_, Uuid>(
            "SELECT id FROM public.work
            WHERE parent_id=ANY($1) AND agent_id=$2 AND deleted_at IS NULL ORDER BY id FOR UPDATE",
        )
        .bind(&pending)
        .bind(agent)
        .fetch_all(&mut **tx)
        .await?;
        descendants.extend(pending);
        pending = children;
    }
    Ok(descendants)
}

pub(super) enum DeletionBlock {
    AwaitingReply,
    Active,
    Notification,
    Goal,
    Retained,
}

pub(super) async fn soft_delete(
    tx: &mut Transaction<'_, Postgres>,
    scope: Scope,
    id: Uuid,
) -> Result<Option<DeletionBlock>, LaunchError> {
    let descendants = deletion_tree(tx, scope, id).await?;
    // A live task, pending delivery or retention reason needs its owning runtime to stop or
    // finalize it. Do not mask incomplete work by hiding the related durable receipts.
    let (waiting, active, notification, goal, retained): (bool, bool, bool, bool, bool) = sqlx::query_as(
        "SELECT bool_or(w.status NOT IN ('SUCCESS','ERROR') AND w.paused AND
                COALESCE(w.data#>>'{input_request,status}'='pending' OR w.data ? 'awaiting_reply',false)),
            bool_or(w.status NOT IN ('SUCCESS','ERROR') OR w.lease_token IS NOT NULL OR w.cancel_requested
                OR EXISTS (SELECT FROM public.work_attempts a WHERE a.work_id=w.id AND a.finished_at IS NULL AND a.status='CLAIMED')),
            bool_or(EXISTS (SELECT FROM public.conversation_work_links l WHERE l.work_id=w.id
                        AND l.notification_state NOT IN ('DELIVERED','SKIPPED'))),
            bool_or(COALESCE(w.data->'retention_reasons' @> '[\"goal_judgement\"]'::jsonb,false)),
            bool_or(CASE WHEN jsonb_typeof(w.data->'retention_reasons')='array'
                THEN jsonb_array_length(w.data->'retention_reasons')>0 ELSE false END)
         FROM public.work w WHERE w.id=ANY($1)",
    ).bind(&descendants).fetch_one(&mut **tx).await?;
    if waiting {
        return Ok(Some(DeletionBlock::AwaitingReply));
    }
    if active {
        return Ok(Some(DeletionBlock::Active));
    }
    if notification {
        return Ok(Some(DeletionBlock::Notification));
    }
    if goal {
        return Ok(Some(DeletionBlock::Goal));
    }
    if retained {
        return Ok(Some(DeletionBlock::Retained));
    }
    sqlx::query(
        "UPDATE public.work SET deleted_at=clock_timestamp(),deleted_by=$2,
                 updated_at=clock_timestamp(),updated_by=$2,revision=revision+1 WHERE id=ANY($1)",
    )
    .bind(&descendants)
    .bind(scope.user)
    .execute(&mut **tx)
    .await?;
    let notices = descendants.into_iter().rev().map(|id| json!({"id":id})).collect();
    websocket::notify_many(tx, "task.delete", None, notices).await?;
    Ok(None)
}
