//! Repair missing system Goals and migrate only the former generated labels.
use std::time::Duration;

use axum::http::HeaderMap;
use serde_json::json;
use sqlx::PgPool;
use tokio::time::{MissedTickBehavior, interval, timeout};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::{DESCRIPTION_EN, DESCRIPTION_FR, TITLE_EN, TITLE_FR, provision};
use crate::{
    app::{
        document,
        goal::{calendar, commands},
        memory,
    },
    core::{http::ApiError, user, websocket},
};

const OLD_TITLE_EN: &str = "Weekly retrospective";
const OLD_TITLE_FR: &str = "Rétrospective hebdomadaire";
const OLD_DESCRIPTION_EN: &str = "<p>Review recent work and improve your personal skills from observable evidence every week.</p>";
const OLD_DESCRIPTION_FR: &str = "<p>Chaque semaine, examiner le travail récent et améliorer ses compétences personnelles à partir de preuves observables.</p>";

pub(crate) async fn serve_weekly_retrospectives(pool: PgPool, shutdown: CancellationToken) {
    let period = Duration::from_secs(60);
    let mut timer = interval(period);
    timer.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            biased;
            _ = shutdown.cancelled() => return,
            _ = timer.tick() => {}
        }
        tokio::select! {
            _ = shutdown.cancelled() => return,
            result = timeout(period, reconcile(&pool)) => match result {
                Ok(Ok(())) => {},
                Ok(Err(_)) => tracing::warn!("Weekly retrospective scan failed"),
                Err(_) => tracing::warn!("Weekly retrospective scan timed out"),
            }
        }
    }
}

async fn reconcile(pool: &PgPool) -> Result<(), sqlx::Error> {
    // Discovery transfers only the two bounded sets of keys. Each repair
    // still checks the current state under its own transaction locks.
    let (agents, pending): (Vec<i32>, Vec<Uuid>) = sqlx::query_as(
        "SELECT ARRAY(
             SELECT a.id FROM public.agents a WHERE a.deleted_at IS NULL
               AND NOT EXISTS(SELECT FROM public.goals g WHERE g.agent_id=a.id
                 AND g.is_weekly_retrospective AND g.deleted_at IS NULL)
             ORDER BY a.id LIMIT 20
         ), ARRAY(
             SELECT g.id FROM public.goals g JOIN public.agents a ON a.id=g.agent_id
             WHERE g.is_weekly_retrospective AND g.deleted_at IS NULL AND a.deleted_at IS NULL
               AND (g.title IN ($1,$2) OR g.description IN ($3,$4))
             ORDER BY g.id LIMIT 20
         )",
    )
    .bind(OLD_TITLE_EN)
    .bind(OLD_TITLE_FR)
    .bind(OLD_DESCRIPTION_EN)
    .bind(OLD_DESCRIPTION_FR)
    .fetch_one(pool)
    .await?;
    for agent in agents {
        if repair(pool, agent).await.is_err() {
            tracing::warn!(agent, "Could not provision weekly retrospective");
        }
    }
    for goal in pending {
        if refresh(pool, goal).await.is_err() {
            tracing::warn!(%goal, "Could not update weekly retrospective labels");
        }
    }
    Ok(())
}

pub(super) async fn repair(pool: &PgPool, agent: i32) -> Result<Option<Uuid>, ApiError> {
    let mut tx = pool.begin().await?;
    user::lock_account_sharing(&mut tx).await?;
    let created = provision(&mut tx, None, agent, &HeaderMap::new()).await?;
    if let Some(id) = created {
        websocket::notify(&mut tx, "goal.create", None, json!({"id":id})).await?;
    }
    tx.commit().await?;
    Ok(created)
}

#[derive(sqlx::FromRow)]
struct Retrospective {
    title: String,
    description: String,
    active: bool,
    agent_id: i32,
    tracking_document_id: Uuid,
    user_id: i32,
}

pub(super) async fn refresh(pool: &PgPool, goal: Uuid) -> Result<bool, ApiError> {
    let mut tx = pool.begin().await?;
    user::lock_account_sharing(&mut tx).await?;
    let Some(row) = sqlx::query_as::<_, Retrospective>(
        "SELECT g.title,g.description,g.status='ACTIVE' AS active,g.agent_id,g.tracking_document_id,a.user_id
         FROM public.goals g JOIN public.agents a ON a.id=g.agent_id AND a.deleted_at IS NULL
         WHERE g.id=$1 AND g.deleted_at IS NULL AND g.is_weekly_retrospective
         FOR NO KEY UPDATE OF g,a SKIP LOCKED",
    ).bind(goal).fetch_optional(&mut *tx).await? else {
        return Ok(false);
    };

    // The operator may have customized either field since the scan.
    let title = match row.title.as_str() {
        OLD_TITLE_EN => Some(TITLE_EN),
        OLD_TITLE_FR => Some(TITLE_FR),
        _ => None,
    };
    let description = match row.description.as_str() {
        OLD_DESCRIPTION_EN => Some(DESCRIPTION_EN),
        OLD_DESCRIPTION_FR => Some(DESCRIPTION_FR),
        _ => None,
    };
    if title.is_none() && description.is_none() {
        return Ok(false);
    }
    if let Some(title) = title {
        commands::snapshot_cycle_titles(&mut tx, goal).await?;
        document::rename_goal_tracking_system(
            &mut tx,
            row.user_id,
            row.agent_id,
            goal,
            row.tracking_document_id,
            title,
        )
        .await?;
    }
    sqlx::query(
        "UPDATE public.goals SET title=coalesce($2,title),description=coalesce($3,description),
         updated_by=NULL,updated_at=statement_timestamp(),revision=revision+1 WHERE id=$1",
    )
    .bind(goal)
    .bind(title)
    .bind(description)
    .execute(&mut *tx)
    .await?;
    calendar::sync_plan(&mut tx, goal, row.active).await?;
    memory::stage_goal_projections(&mut tx, &[goal]).await?;
    websocket::notify(&mut tx, "goal.update", None, json!({"id":goal})).await?;
    tx.commit().await?;
    Ok(true)
}
