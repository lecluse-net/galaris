//! Synchronous global and targeted sweeps share a single advisory lock.
use axum::{Json, Router, extract::State, http::HeaderMap, routing::post};
use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::Value;
use sqlx::{PgConnection, Postgres, Transaction};
use uuid::Uuid;

use super::access::authorize_agent;
use crate::core::{
    http::{ApiError, AppState},
    params::crypto::Encryption,
    user::Actor,
};

mod memberships;
#[cfg(test)]
mod tests;
mod topic_maintenance;

pub(super) fn routes() -> Router<AppState> {
    Router::new().route("/api/memory/link-reconciliation", post(launch))
}

#[derive(sqlx::FromRow)]
struct Sweep {
    status: Option<String>,
    trigger: Option<String>,
    created_at: Option<DateTime<Utc>>,
    scheduled_at: Option<DateTime<Utc>>,
    completed_at: Option<DateTime<Utc>>,
}

pub(super) async fn status(
    db: &mut PgConnection,
    mode: String,
    hours: i64,
) -> Result<Value, sqlx::Error> {
    let sweep = sqlx::query_as::<_, Sweep>(
        "WITH sweeps AS (
             SELECT status, nullif(payload->>'trigger', '') AS trigger, created_at, updated_at,
                    idempotency_key LIKE 'link_reconcile_global:scheduled:%' AS scheduled
             FROM public.memory_automation_jobs
             WHERE kind = 'link_reconcile' AND idempotency_key LIKE 'link_reconcile_global:%'
         ), dates AS (
             SELECT max(created_at) FILTER (WHERE scheduled) AS scheduled_at,
                    max(updated_at) FILTER (WHERE status = 'success') AS completed_at
             FROM sweeps
         )
         SELECT * FROM dates LEFT JOIN (
             SELECT status, trigger, created_at FROM sweeps ORDER BY created_at DESC LIMIT 1
         ) latest ON true",
    )
    .fetch_one(db)
    .await?;
    let scheduled = matches!(mode.as_str(), "scheduled" | "after_dream_and_scheduled");
    let next = scheduled.then(|| {
        let now = Utc::now();
        sweep.scheduled_at.map_or(now, |last| (last + chrono::Duration::hours(hours)).max(now))
    });
    Ok(serde_json::json!({
        "trigger_mode": mode,
        "after_dream_enabled": matches!(mode.as_str(), "after_dream" | "after_dream_and_scheduled"),
        "scheduled_enabled": scheduled,
        "interval_hours": hours,
        "idle_only": true,
        "latest_job_status": sweep.status,
        "latest_job_trigger": sweep.trigger,
        "latest_job_created_at": sweep.created_at,
        "last_completed_at": sweep.completed_at,
        "next_scheduled_at": next,
        "job_pending": matches!(sweep.status.as_deref(), Some("pending" | "running")),
    }))
}

#[derive(Default, Serialize)]
struct Counts {
    scope_item_id: Option<Uuid>,
    sources_scanned: i64,
    desired: i64,
    created: i64,
    updated: i64,
    removed: i64,
    unchanged: i64,
    manual_conflicts: i64,
    incomplete_sources: i64,
    contact_memberships_created: i64,
    contact_memberships_updated: i64,
    contact_memberships_removed: i64,
    topic_contact_memberships_created: i64,
    topic_contact_memberships_updated: i64,
    topic_contact_memberships_removed: i64,
    suggestions_available: bool,
}

#[derive(Debug, Serialize)]
struct Suggestion {
    source_item_id: Uuid,
    target_item_id: Uuid,
    relation_type: String,
    confidence: f64,
    metadata: Value,
}

async fn launch(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<Counts>, ApiError> {
    let mut tx = state.pool.begin().await?;
    actor.lock_identity(&mut tx, &headers).await?;
    authorize_agent(&mut tx, &actor, None, &["MEMORY_ADMIN"], false).await?;
    let counts = reconcile(&mut tx, actor.user.id, state.encryption.as_deref()).await?;
    tx.commit().await?;
    Ok(Json(counts))
}

async fn reconcile(
    tx: &mut Transaction<'_, Postgres>,
    user: i32,
    encryption: Option<&Encryption>,
) -> Result<Counts, sqlx::Error> {
    scoped(tx, Some(user), encryption, None, true).await
}

pub(super) async fn rebuild(
    pool: &sqlx::PgPool,
    encryption: Option<&Encryption>,
    item: Option<Uuid>,
    suggestions: bool,
) -> Result<Value, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let counts = scoped(&mut tx, None, encryption, item, suggestions).await?;
    tx.commit().await?;
    Ok(serde_json::json!(counts))
}

pub(super) async fn lock(db: &mut PgConnection) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock(6412907331::bigint)")
        .execute(db)
        .await?;
    Ok(())
}

/// Only rebuild Process links. Caller holds the reconciliation lock before
/// changing either endpoint, in the same order as the global sweep.
pub(super) async fn process(db: &mut PgConnection, item: Uuid) -> Result<(), sqlx::Error> {
    let mut counts = Counts { scope_item_id: Some(item), ..Default::default() };
    write_links(db, None, &mut counts, Family::Process).await?;
    if counts.created + counts.updated + counts.removed > 0 {
        super::realtime::projection_updated(db, item).await?;
    }
    Ok(())
}

async fn scoped(
    tx: &mut Transaction<'_, Postgres>,
    user: Option<i32>,
    encryption: Option<&Encryption>,
    item: Option<Uuid>,
    with_suggestions: bool,
) -> Result<Counts, sqlx::Error> {
    lock(tx).await?;
    if let Some(id) = item {
        sqlx::query(
            "SELECT id FROM public.memory_items WHERE id=$1 AND deleted_at IS NULL FOR SHARE",
        )
        .bind(id)
        .fetch_one(&mut **tx)
        .await?;
    }
    // Freeze the source joins once for both membership tables and links.
    sqlx::query(include_str!("link_reconciliation/sources.sql"))
        .bind(item)
        .execute(&mut **tx)
        .await?;
    let (sources_scanned, incomplete_sources) = sqlx::query_as(
        "SELECT count(*),count(*) FILTER(WHERE incomplete) FROM pg_temp.memory_reconcile_sources",
    )
    .fetch_one(&mut **tx)
    .await?;
    let suggestions = if with_suggestions {
        topic_maintenance::suggestions(tx, encryption).await?
    } else {
        None
    };
    let mut counts = Counts {
        scope_item_id: item,
        sources_scanned,
        incomplete_sources,
        suggestions_available: suggestions.is_some(),
        ..Default::default()
    };
    memberships::apply(tx, &mut counts).await?;
    write_links(tx, user, &mut counts, Family::Canonical).await?;
    write_links(tx, user, &mut counts, Family::TopicContact).await?;
    if let Some(links) = suggestions {
        // Unavailable vectors are different from an available empty plan.
        write_links(tx, user, &mut counts, Family::Suggestions(&links)).await?;
    }
    sqlx::query("DROP TABLE pg_temp.memory_reconcile_sources")
        .execute(&mut **tx)
        .await?;
    Ok(counts)
}

enum Family<'a> {
    Canonical,
    Process,
    TopicContact,
    Suggestions(&'a [Suggestion]),
}

async fn write_links(
    db: &mut PgConnection,
    user: impl Into<Option<i32>>,
    counts: &mut Counts,
    family: Family<'_>,
) -> Result<(), sqlx::Error> {
    // This shared summary may change when the last contributing memory is
    // removed, even though neither endpoint is the requested item.
    let scope = if matches!(family, Family::TopicContact) {
        None
    } else {
        counts.scope_item_id
    };
    let (desired,managed,suggestions):(&str,&[&str],Option<&[Suggestion]>)=match family {
        Family::Process=>(include_str!("link_reconciliation/process.sql"),&["process.result_membership"],None),
        Family::Canonical=>(concat!(include_str!("link_reconciliation/canonical.sql")," UNION ALL ",
            include_str!("link_reconciliation/process.sql")),&[
            "memory.topic_membership","memory.contact_membership","goal.cycle_membership","process.result_membership"
        ],None),
        Family::TopicContact=>(
            r#"SELECT DISTINCT topic_item_id,contact_item_id,'topic_involves_contact',
                    'memory.topic_contact_membership',1.0::float8,false,
                    '{"managed_projection":true,"projection_kind":"topic_contact"}'::jsonb
               FROM public.memory_topic_contact_scopes"#,
            &["memory.topic_contact_membership"],None),
        Family::Suggestions(values)=>(
            "SELECT DISTINCT ON (source_item_id,target_item_id,relation_type)
                 source_item_id,target_item_id,relation_type,'memory.topic_maintenance',
                 confidence,true,metadata
             FROM jsonb_array_elements($4::jsonb) WITH ORDINALITY AS s(item,position)
             CROSS JOIN LATERAL jsonb_to_record(s.item) AS link(source_item_id uuid,target_item_id uuid,
                  relation_type text,confidence float8,metadata jsonb)
             WHERE $3::uuid IS NULL OR $3 IN (source_item_id,target_item_id)
             ORDER BY source_item_id,target_item_id,relation_type,s.position DESC",
            &["memory.topic_maintenance"],Some(values)),
    };
    let sql = include_str!("link_reconciliation/write.sql").replace("/* source */", desired);
    let user: Option<i32> = user.into();
    let mut query = sqlx::query_as::<_, (i64, i64, i64, i64, i64)>(&sql)
        .bind(user)
        .bind(managed)
        .bind(scope);
    if let Some(values) = suggestions {
        query = query.bind(sqlx::types::Json(values));
    }
    let (total, created, updated, removed, unchanged) = query.fetch_one(db).await?;
    counts.desired += total;
    counts.created += created;
    counts.updated += updated;
    counts.removed += removed;
    counts.unchanged += unchanged;
    // Includes manual links, edges owned by another projection and any
    // concurrent writer winning the unique natural key during insertion.
    counts.manual_conflicts += total - created - updated - unchanged;
    Ok(())
}
