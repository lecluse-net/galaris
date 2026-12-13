//! Apply a pending maintenance decision against both recorded revisions.
use super::*;
use crate::app::memory::{forgetting::PersonalForget, realtime};
use axum::extract::rejection::JsonRejection;
use serde::Deserialize;

#[derive(Deserialize)]
pub(super) struct Action {
    canonical_item_id: Option<Uuid>,
}

pub(super) async fn handle(
    State(state): State<AppState>,
    #[cfg(target_os = "linux")] roots: Option<axum::Extension<crate::app::memory::CleanupRoots>>,
    actor: Actor,
    headers: HeaderMap,
    path: Result<Path<Uuid>, PathRejection>,
    body: Result<Json<Action>, JsonRejection>,
) -> Result<Json<Finding>, ApiError> {
    let id = identifier(path)?;
    let mut db = state.pool.begin().await?;
    let (agent, primary, related) = scope(&mut db, &actor, &headers, id).await?;
    let Json(action) = body.map_err(|_| {
        ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid Memory finding action.",
        )
    })?;

    // Use the Contact and erasure lock before private seals. Document writers
    // lock the canonical row before its companion. The list and dismiss paths
    // lock items in UUID order before the finding.
    sqlx::query("SELECT pg_advisory_xact_lock(38172,$1)")
        .bind(agent)
        .execute(&mut *db)
        .await?;
    let documents: Vec<Uuid> = sqlx::query_scalar(
        "SELECT d.id FROM public.documents d JOIN public.memory_items m ON m.id=d.id
            WHERE d.id IN ($1,$2) AND m.node_kind='document' AND m.owner_agent_id=$3
            AND d.owner_agent_id=$3 AND d.deleted_at IS NULL
            ORDER BY d.id FOR UPDATE OF d",
    )
    .bind(primary)
    .bind(related)
    .bind(agent)
    .fetch_all(&mut *db)
    .await?;
    let items = sqlx::query_as::<_, (Uuid, i32, bool)>(
        "SELECT m.id, coalesce(d.revision,m.revision), m.deleted_at IS NULL
         FROM public.memory_items m LEFT JOIN public.documents d ON d.id=m.id AND d.id=ANY($4)
         WHERE m.id IN ($1,$2) AND m.owner_agent_id=$3
           AND (m.node_kind<>'document' OR d.id IS NOT NULL)
         ORDER BY m.id FOR UPDATE OF m",
    )
    .bind(primary)
    .bind(related)
    .bind(agent)
    .bind(documents)
    .fetch_all(&mut *db)
    .await?;
    let item = |id| items.iter().find(|row| row.0 == id).ok_or_else(absent);
    let (_, revision, live) = *item(primary)?;
    let other = related.map(item).transpose()?;
    let mut finding = sqlx::query_as::<_, Finding>(
        "SELECT * FROM public.memory_findings WHERE id=$1 AND primary_item_id=$2
         AND related_item_id IS NOT DISTINCT FROM $3 FOR UPDATE",
    )
    .bind(id)
    .bind(primary)
    .bind(related)
    .fetch_optional(&mut *db)
    .await?
    .ok_or_else(absent)?;
    if finding.status != "pending" {
        return Err(resolved());
    }
    if !live {
        return Err(absent());
    }
    let stale = revision != finding.primary_revision
        || other.is_some_and(|row| !row.2 || Some(row.1) != finding.related_revision);
    #[cfg(target_os = "linux")]
    let cleanup = roots.is_some();
    #[cfg(not(target_os = "linux"))]
    let cleanup = false;
    let jobs: Option<PersonalForget> = if stale {
        None
    } else if let Some(related) = related {
        let request = merge::Request {
            agent,
            user: actor.user.id,
            primary,
            related,
            selected: action.canonical_item_id,
            cleanup,
        };
        Box::pin(merge::pair(&mut db, &mut finding, request)).await?
    } else {
        sqlx::query(
            "UPDATE public.memory_items SET old_at=clock_timestamp(),old_reason=$2,
            updated_by=$3,updated_at=clock_timestamp(),lock_version=lock_version+1 WHERE id=$1",
        )
        .bind(primary)
        .bind(format!("age:{}d", finding.threshold as i32))
        .bind(actor.user.id)
        .execute(&mut *db)
        .await?;
        None
    };
    let result = sqlx::query_as::<_, Finding>(
        "UPDATE public.memory_findings SET status=$2, resolved_by=$3,
            resolved_at=clock_timestamp(), details=$4
         WHERE id=$1 AND status='pending' RETURNING *",
    )
    .bind(id)
    .bind(if stale { "obsolete" } else { "applied" })
    .bind((!stale).then_some(actor.user.id))
    .bind(finding.details)
    .fetch_optional(&mut *db)
    .await?
    .ok_or_else(resolved)?;
    if !stale {
        realtime::invalidate_agent(&mut db, agent).await?;
    }
    db.commit().await?;
    #[cfg(target_os = "linux")]
    if let (Some(roots), Some(jobs)) = (roots, jobs) {
        roots
            .process_committed(
                &state.pool,
                &state.shutdown,
                jobs.legacy_jobs,
                jobs.managed_jobs,
            )
            .await;
    }
    #[cfg(not(target_os = "linux"))]
    let _ = jobs;
    Ok(Json(result))
}
