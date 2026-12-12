//! Durable coordination. The parent owns consolidation and keeps its scheduler.
use serde_json::{Value, json};
use sqlx::{FromRow, PgPool, Postgres, Transaction};
use uuid::Uuid;

use super::native_text::WORKER;
use crate::core::websocket;

#[derive(FromRow)]
struct Contribution {
    id: Uuid,
    revision: i32,
    label: String,
    status: String,
    feedback: Option<String>,
    data: Value,
    settled: bool,
}

impl Contribution {
    fn append(&self, context: &mut String) {
        let peer = self.data["awaiting_reply"]["peer_display"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or(&self.label);
        let blocker = self.data["objective_blocker"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let outcome = if self.data["plan_skipped"] == true {
            "SKIPPED"
        } else if self.status == "SUCCESS" && blocker.is_some() {
            "BLOCKED"
        } else {
            &self.status
        };
        context.push_str(&format!(
            "\n\n### {peer} (galaris://work/{}, {outcome})\n",
            self.id
        ));
        let failed = self.status == "ERROR";
        if failed {
            context.push_str("⚠️ ");
        } else if outcome == "BLOCKED"
            && let Some(reason) = blocker
        {
            context.push_str(reason);
            context.push_str("\n\n");
        }
        let missing = match (self.data["language"].as_str(), failed) {
            (Some("fr"), true) => "aucune réponse",
            (Some("fr"), false) => "(réponse vide)",
            (Some("zh"), true) => "未收到回复",
            (Some("zh"), false) => "（回复为空）",
            (_, true) => "no response",
            (_, false) => "(empty response)",
        };
        context.push_str(
            self.feedback
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(missing),
        );
    }
}

// A concurrent stop can reach this point before or after a sibling. Lock the
// parent first, then read all siblings in the same order used for rendering.
pub(super) async fn consolidate(
    tx: &mut Transaction<'_, Postgres>,
    parent: Uuid,
    trigger: Uuid,
    expected_revision: Option<i32>,
) -> Result<(), sqlx::Error> {
    let Some(mut data) = sqlx::query_scalar::<_, Value>(
        "SELECT data FROM work WHERE id=$1 AND deleted_at IS NULL AND paused
           AND status='DISPATCH' AND lease_token IS NULL AND NOT cancel_requested
           AND (lease_owner IS NULL OR lease_owner=$2)
           AND jsonb_typeof(data->'pause_reasons')='array'
           AND data->'pause_reasons' ?| ARRAY['child','await']
           FOR NO KEY UPDATE",
    )
    .bind(parent)
    .bind(WORKER)
    .fetch_optional(&mut **tx)
    .await?
    else {
        return Ok(());
    };
    let reasons = data["pause_reasons"].as_array().expect("checked by SQL");
    if super::has_manual_hold(reasons) {
        return Ok(());
    }
    // Leave instructions with their owner until they have been applied. Do
    // not release work against a superseded objective or consume its evidence.
    if sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT FROM work_amendments WHERE work_id=$1 AND applied_at IS NULL)",
    )
    .bind(parent)
    .fetch_one(&mut **tx)
    .await?
    {
        return Ok(());
    }
    let children = sqlx::query_as::<_, Contribution>(
        "SELECT id,revision,label,status::text,feedback,data,
            (status IN ('SUCCESS','ERROR') AND lease_token IS NULL
             AND (lease_owner IS NULL OR lease_owner=$2)) AS settled
         FROM work WHERE parent_id=$1 AND deleted_at IS NULL AND
            (jsonb_typeof(data->'awaiting_reply')='object' OR data->'delegated'='true'::jsonb)
         ORDER BY created_at,id FOR NO KEY UPDATE",
    )
    .bind(parent)
    .bind(WORKER)
    .fetch_all(&mut **tx)
    .await?;
    if children.iter().any(|c| !c.settled)
        || !children.iter().any(|c| {
            c.id == trigger && expected_revision.is_none_or(|revision| c.revision == revision)
        })
    {
        return Ok(());
    }
    let mut context = data["collab_context"]
        .as_str()
        .unwrap_or_default()
        .trim()
        .to_owned();
    if !context.is_empty() {
        context.push_str("\n\n");
    }
    context.push_str(match data["language"].as_str(){
        Some("fr")=>"Synthétisez les résultats ci-dessous et répondez au demandeur. Ne relancez aucune demande déjà résolue. Signalez uniquement les problèmes pertinents.",
        Some("zh")=>"请汇总以下委派或请求的工作结果并回复。仅报告相关问题，不要重复提交或委派已解决的请求。",
        _=>"Synthesize the following contributions and answer the requester. Report only relevant issues. Do not repeat or delegate requests already resolved.",
    });
    let mut consumed = Vec::new();
    for child in children.iter().filter(|c| c.data["fanned_in"] != true) {
        child.append(&mut context);
        consumed.push(child.id);
    }
    if consumed.is_empty() {
        return Ok(());
    }
    let remaining: Vec<_> = reasons
        .iter()
        .filter(|r| !matches!(r.as_str(), Some("await" | "child")))
        .cloned()
        .collect();
    if remaining.is_empty() {
        data.as_object_mut().unwrap().remove("pause_reasons");
    } else {
        data["pause_reasons"] = json!(remaining);
    }
    data["collab_context"] = json!(context);
    data["collab_rounds"] = json!(
        data["collab_rounds"]
            .as_u64()
            .unwrap_or(0)
            .saturating_add(1)
    );
    sqlx::query("UPDATE work SET data=$2,paused=$3,next_attempt_at=CASE WHEN data ? 'native_retry' AND NOT $3 THEN clock_timestamp() ELSE next_attempt_at END,revision=revision+1,updated_at=clock_timestamp() WHERE id=$1")
        .bind(parent).bind(data).bind(!remaining.is_empty()).execute(&mut **tx).await?;
    sqlx::query("UPDATE work SET data=data || '{\"fanned_in\":true}'::jsonb,revision=revision+1,updated_at=clock_timestamp() WHERE id=ANY($1)")
        .bind(consumed).execute(&mut **tx).await?;
    websocket::notify(tx, "task.update", None, json!({"id":parent})).await
}

/// A peer response can complete only the specific question linked at admission.
/// No new lease or replacement peer is inferred from message content.
async fn resolve_reply(
    tx: &mut Transaction<'_, Postgres>,
    work: Uuid,
    revision: i32,
) -> Result<Option<(Uuid, Uuid)>, sqlx::Error> {
    let Some((question, message, agent)) = sqlx::query_as::<_, (Uuid, Uuid, i32)>(
        "SELECT parent_id,messenger_message_id,agent_id FROM work
         WHERE id=$1 AND revision=$2 AND status IN ('SUCCESS','ERROR') AND lease_token IS NULL
           AND deleted_at IS NULL AND messenger_message_id IS NOT NULL AND agent_id IS NOT NULL
           AND source_work_id=parent_id AND data->>'resolves_await'=parent_id::text",
    )
    .bind(work)
    .bind(revision)
    .fetch_optional(&mut **tx)
    .await?
    else {
        return Ok(None);
    };
    let Some(exchange) = crate::app::messenger::inbound_work::peer_exchange(tx, message).await?
    else {
        return Ok(None);
    };
    if exchange.recipient_agent != agent {
        return Ok(None);
    }
    let Some(parent) = sqlx::query_scalar::<_, Uuid>(
        "SELECT p.id FROM work q JOIN work p ON p.id=q.parent_id AND p.agent_id=q.agent_id
         WHERE q.id=$1 AND q.agent_id=$2 AND p.deleted_at IS NULL
           AND p.status NOT IN ('SUCCESS','ERROR') AND p.lease_token IS NULL
           AND (p.lease_owner IS NULL OR p.lease_owner=$3) FOR NO KEY UPDATE OF p",
    )
    .bind(question)
    .bind(exchange.sender_agent)
    .bind(WORKER)
    .fetch_optional(&mut **tx)
    .await?
    else {
        return Ok(None);
    };
    let Some((status, language, by)) =
        sqlx::query_as::<_, (String, Option<String>, Option<String>)>(
            "SELECT status::text,data->>'language',data->>'resolved_by_work_id' FROM work
         WHERE id=$1 AND parent_id=$2 AND agent_id=$3 AND messenger_connection_id=$4
           AND message_platform=$5 AND message_group_id=$6
           AND data#>>'{awaiting_reply,room_id}'=$6 AND data#>>'{awaiting_reply,peer_user_id}'=$7
           AND lease_token IS NULL AND deleted_at IS NULL
           AND (lease_owner IS NULL OR lease_owner=$8)
           AND (paused OR status IN ('SUCCESS','ERROR')) FOR NO KEY UPDATE",
        )
        .bind(question)
        .bind(parent)
        .bind(exchange.sender_agent)
        .bind(exchange.connection)
        .bind(exchange.platform)
        .bind(exchange.room.to_string())
        .bind(exchange.recipient.to_string())
        .bind(WORKER)
        .fetch_optional(&mut **tx)
        .await?
    else {
        return Ok(None);
    };
    if matches!(status.as_str(), "SUCCESS" | "ERROR") {
        return Ok((by == Some(work.to_string())).then_some((parent, question)));
    }
    if !matches!(status.as_str(), "CREATE" | "PAUSE" | "DISPATCH") {
        return Ok(None);
    }
    let (failed, empty) = match language.as_deref() {
        Some("fr") => (
            "Le collègue n’a pas pu traiter la demande car son travail a échoué.",
            "(réponse vide)",
        ),
        Some("zh") => ("协作方的工作事项失败，未能处理请求。", "（回复为空）"),
        _ => (
            "The peer could not process the request because their work failed.",
            "(empty response)",
        ),
    };
    let changed = sqlx::query(
        "WITH reply AS (
            SELECT id,status,feedback,CASE WHEN jsonb_typeof(data->'objective_blocker')='string'
                THEN NULLIF(btrim(data->>'objective_blocker'),'') END AS blocker
            FROM work WHERE id=$1 AND revision=$2 AND status IN ('SUCCESS','ERROR')
              AND lease_token IS NULL AND deleted_at IS NULL AND parent_id=$3
              AND source_work_id=$3 AND data->>'resolves_await'=$3::uuid::text
              AND messenger_message_id=$4 AND agent_id=$5
              AND (lease_owner IS NULL OR lease_owner=$8) FOR SHARE)
         UPDATE work q SET status=r.status, paused=false, revision=q.revision+1, updated_at=clock_timestamp(),
            feedback=CASE WHEN r.status='ERROR' THEN $6
                ELSE COALESCE(NULLIF(btrim(r.feedback),''),r.blocker,$7) END,
            data=(q.data-'pause_reasons') || jsonb_build_object('resolved_by_work_id',r.id)
               || CASE WHEN r.status='SUCCESS' AND r.blocker IS NOT NULL
                       THEN jsonb_build_object('objective_blocker',r.blocker) ELSE '{}'::jsonb END
         FROM reply r WHERE q.id=$3"
    ).bind(work).bind(revision).bind(question).bind(message).bind(agent).bind(failed).bind(empty).bind(WORKER)
    .execute(&mut **tx).await?.rows_affected();
    if changed == 0 {
        return Ok(None);
    }
    websocket::notify(tx, "task.update", None, json!({"id":question})).await?;
    Ok(Some((parent, question)))
}

pub(super) async fn apply_terminal(
    pool: &PgPool,
    work: Uuid,
    revision: i32,
) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    let parent = sqlx::query_scalar::<_, Uuid>(
        "SELECT parent_id FROM work WHERE id=$1 AND revision=$2 AND deleted_at IS NULL
           AND status IN ('SUCCESS','ERROR') AND lease_token IS NULL AND parent_id IS NOT NULL
           AND (jsonb_typeof(data->'awaiting_reply')='object' OR data->'delegated'='true'::jsonb)",
    )
    .bind(work)
    .bind(revision)
    .fetch_optional(&mut *tx)
    .await?;
    if let Some(parent) = parent {
        consolidate(&mut tx, parent, work, Some(revision)).await?;
    } else if let Some((parent, question)) = resolve_reply(&mut tx, work, revision).await? {
        consolidate(&mut tx, parent, question, None).await?;
    }
    tx.commit().await
}

/// Only the standalone Work worker runs this sweep. Read already settled
/// outcomes, never reclaim a lease or dispatch an inference. Page by identity
/// so an unresolvable old exchange cannot starve the following parents.
pub(super) async fn recover(pool: &PgPool, cursor: &mut Option<Uuid>) -> Result<(), sqlx::Error> {
    let rows = sqlx::query_as::<_,(Uuid,i32)>(
        "SELECT t.id,t.revision FROM work p
         JOIN work q ON q.parent_id=p.id
         JOIN work t ON t.id=q.id OR (t.parent_id=q.id AND t.source_work_id=q.id
                AND t.data->>'resolves_await'=q.id::text AND t.messenger_message_id IS NOT NULL)
         WHERE p.status='DISPATCH' AND p.paused AND p.deleted_at IS NULL
           AND p.lease_token IS NULL AND (p.lease_owner IS NULL OR p.lease_owner=$2)
           AND p.data->'pause_reasons' ?| ARRAY['child','await']
           AND q.deleted_at IS NULL AND q.lease_token IS NULL
           AND (q.lease_owner IS NULL OR q.lease_owner=$2)
           AND (jsonb_typeof(q.data->'awaiting_reply')='object' OR q.data->'delegated'='true'::jsonb)
           AND q.data->'fanned_in' IS DISTINCT FROM 'true'::jsonb
           AND (t.id=q.id OR q.paused AND q.status IN ('CREATE','PAUSE','DISPATCH'))
           AND t.status IN ('SUCCESS','ERROR') AND t.deleted_at IS NULL AND t.lease_token IS NULL
           AND (t.lease_owner IS NULL OR t.lease_owner=$2)
           AND ($1::uuid IS NULL OR t.id>$1)
         ORDER BY t.id LIMIT 32"
    ).bind(*cursor).bind(super::native_text::WORKER).fetch_all(pool).await?;
    let full = rows.len() == 32;
    for (work, revision) in rows {
        *cursor = Some(work);
        apply_terminal(pool, work, revision).await?;
    }
    if !full {
        *cursor = None
    }
    Ok(())
}
