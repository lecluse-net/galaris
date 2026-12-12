//! Operations counters belong to the launcher management scope. A dialogue
//! grant permits selecting the agent but never adds runs to this scope.
use axum::{
    Json, Router,
    extract::{Query, State, rejection::QueryRejection},
    http::{HeaderMap, StatusCode},
    routing::get,
};
use serde::Deserialize;
use serde_json::Value;
use sqlx::PgConnection;

use crate::{
    app::agent::dialogue::lock_human_dialogue_for_role,
    core::{
        authorize,
        http::{ApiError, AppState, localized},
        params,
        user::Actor,
    },
};

const READ: &[&str] = &["PROCESS_READ", "PROCESS_EDIT", "PROCESS_ADMIN"];

pub(super) fn routes() -> Router<AppState> {
    Router::new().route("/api/processes/operations", get(operations))
}

#[derive(Deserialize)]
struct Filter {
    agent_id: Option<i32>,
}

async fn operations(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    query: Result<Query<Filter>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let invalid = || ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid agent_id");
    let Query(Filter { agent_id }) = query.map_err(|_| invalid())?;
    if agent_id.is_some_and(|id| id <= 0) {
        return Err(invalid());
    }
    let mut tx = state.pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
        .execute(&mut *tx)
        .await?;
    if !authorize::check_any_in(&mut *tx, &actor, READ).await? {
        return Err(authorize::missing_privileges(&headers, READ));
    }
    let global = authorize::check_any_in(&mut *tx, &actor, &["AGENT_MANAGE_ALL"]).await?;
    if let Some(agent) = agent_id
        && !global
        && !lock_human_dialogue_for_role(&mut tx, agent, actor.user.id, actor.role_id).await?
    {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            localized(
                &headers,
                ["Agent not found.", "Agent introuvable.", "未找到智能体。"],
            ),
        ));
    }
    let result = counters(&mut tx, (!global).then_some(actor.user.id), agent_id).await?;
    tx.commit().await?;
    Ok(Json(result))
}

async fn counters(
    db: &mut PgConnection,
    manager: Option<i32>,
    agent: Option<i32>,
) -> Result<Value, ApiError> {
    const REFRESH: &str = "PROCESS_REFRESH_STALENESS_SECONDS";
    const START: &str = "PROCESS_START_TIMEOUT_SECONDS";
    let values = params::stored_values_in(&mut *db, &[REFRESH, START]).await?;
    let seconds = |name: &str| {
        params::normalized_runtime_value(name, values.get(name).and_then(Option::as_deref))
            .and_then(|v| v.parse::<f64>().ok())
            .ok_or_else(ApiError::internal)
    };
    let stale = 60_f64.max(seconds(REFRESH)? * 3.).max(seconds(START)? * 2.);

    // process_start_jobs.run_id is unique. Restrict pending jobs in the join
    // so completed jobs do not remove their runs from the status counts.
    Ok(sqlx::query_scalar(
        "WITH grouped AS (
            SELECT r.status, count(*) AS total,
                   count(j.id) AS pending, min(j.created_at) AS oldest,
                   count(*) FILTER (WHERE r.status IN ('running','waiting','unknown','cancelling')
                       AND extract(epoch FROM now() - coalesce(r.updated_at,r.created_at)) >= $3::float8) AS stale,
                   count(*) FILTER (WHERE r.status='error' AND r.created_at >= now() - interval '24 hours') AS failed
              FROM public.process_runs r
              LEFT JOIN public.process_start_jobs j ON j.run_id=r.id AND j.status='pending'
             WHERE r.deleted_at IS NULL
               AND ($1::integer IS NULL OR r.launcher_agent_id IN (
                   SELECT id FROM public.agents WHERE user_id=$1 AND deleted_at IS NULL))
               AND ($2::integer IS NULL OR r.launcher_agent_id=$2)
             GROUP BY r.status
        )
        SELECT jsonb_build_object(
            'status_counts', coalesce(jsonb_object_agg(status,total),'{}'::jsonb),
            'pending_start_jobs', coalesce(sum(pending),0),
            'stale_active_runs', coalesce(sum(stale),0),
            'failed_last_24h', coalesce(sum(failed),0),
            'oldest_pending_job_seconds', CASE WHEN min(oldest) IS NOT NULL
                THEN greatest(0,extract(epoch FROM now() - min(oldest))) END,
            'checked_at', now()
        ) FROM grouped",
    )
    .bind(manager)
    .bind(agent)
    .bind(stale)
    .fetch_one(db)
    .await?)
}

#[cfg(test)]
pub(super) async fn verify(
    pool: &sqlx::PgPool,
    client: &reqwest::Client,
    base: &str,
    agent: i32,
    external: uuid::Uuid,
    owner: &str,
    reader: &str,
    denied: &str,
) {
    use serde_json::json;

    let get = |url: &str, token: &str| client.get(url).bearer_auth(token).send();
    let route = format!("{base}/operations");
    let filtered = format!("{route}?agent_id={agent}");
    assert_eq!(
        get(&route, denied).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        get(&filtered, reader).await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        get(&format!("{route}?agent_id=0"), owner)
            .await
            .unwrap()
            .status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );

    sqlx::query(
        "INSERT INTO public.process_start_jobs(run_id,created_at)
                 VALUES($1,now()-interval '2 minutes')",
    )
    .bind(external)
    .execute(pool)
    .await
    .unwrap();
    let empty = get(&route, reader)
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(empty["status_counts"], json!({}));
    assert_eq!(empty["pending_start_jobs"], 0);
    assert!(empty["oldest_pending_job_seconds"].is_null());
    let summary = get(&filtered, owner)
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(summary["status_counts"], json!({"running":1,"success":1}));
    assert_eq!(summary["pending_start_jobs"], 1);
    assert!(summary["oldest_pending_job_seconds"].as_f64().unwrap() >= 120.);
    sqlx::query("DELETE FROM public.process_start_jobs WHERE run_id=$1")
        .bind(external)
        .execute(pool)
        .await
        .unwrap();
}
