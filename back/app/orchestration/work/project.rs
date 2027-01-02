//! Only Work can attach an existing run. A task reference grants no Work access.
use axum::http::StatusCode;
use serde_json::{Value, json};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::{
    app::connection::capabilities::{self, Capability, Kind, State},
    core::http::ApiError,
};

pub(super) async fn agent_access(db: &mut PgConnection, agent: i32) -> Result<Option<String>, ApiError> {
    let Some((connection, service, scope)) =
        crate::app::connection::lock_management_account(db, agent, "work", None).await?
    else {
        return Ok(None);
    };
    let get = Capability {
        name: "work_get",
        kind: Kind::Tool,
        default: State::Enabled,
        native: true,
    };
    match capabilities::resolve(db, connection, service, get).await {
        Ok(result) if result.effective_state == State::Enabled => Ok(Some(scope)),
        Err(capabilities::Error::Storage(error)) => Err(error.into()),
        _ => Ok(None),
    }
}

pub(crate) async fn attach_project(
    db: &mut PgConnection,
    user: Option<i32>,
    agent: Option<i32>,
    task: i32,
    work: Uuid,
    work_allowed: bool,
    manage_all: bool,
) -> Result<(), ApiError> {
    let unavailable = || ApiError::new(StatusCode::NOT_FOUND, "Work unavailable");
    if !work_allowed || (user.is_some() == agent.is_some()) {
        return Err(unavailable());
    }
    let scope = match agent {
        Some(id) => match agent_access(db, id).await? {
            Some(scope) => scope,
            None => return Err(unavailable()),
        },
        None => String::new(),
    };
    let linked: Option<Option<i32>> = sqlx::query_scalar(concat!(
        "SELECT w.project_task_id FROM public.work w
         JOIN public.agents a ON a.id=w.agent_id AND a.deleted_at IS NULL
         WHERE w.id=$1 AND w.deleted_at IS NULL
         ", include_str!("project_scope.sql"), "
         FOR UPDATE OF w FOR SHARE OF a",
    ))
    .bind(work)
    .bind(user)
    .bind(manage_all && user.is_some())
    .bind(agent)
    .bind(scope)
    .fetch_optional(&mut *db)
    .await?;
    if linked.ok_or_else(unavailable)?.is_some() {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "Work already attributed",
        ));
    }
    sqlx::query("UPDATE public.work SET project_task_id=$2 WHERE id=$1")
        .bind(work)
        .bind(task)
        .execute(db)
        .await?;
    Ok(())
}

#[derive(sqlx::FromRow)]
struct Evidence {
    id: Uuid,
    summary: Value,
    seconds: Option<f64>,
}

pub(crate) async fn project_report(
    db: &mut PgConnection,
    user: Option<i32>,
    agent: Option<i32>,
    task: i32,
    work_allowed: bool,
    manage_all: bool,
) -> Result<Value, ApiError> {
    let unavailable = json!({"works":[],"duration_seconds":null,"inference_cost":null,
                             "missing_evidence":true,"estimated":false});
    if !work_allowed || (user.is_some() == agent.is_some()) {
        return Ok(unavailable);
    }
    let scope = match agent {
        Some(id) => match agent_access(db, id).await? {
            Some(scope) => scope,
            None => return Ok(unavailable),
        },
        None => String::new(),
    };
    let rows = sqlx::query_as::<_, Evidence>(concat!(
        "SELECT w.id, jsonb_build_object(
           'id',w.id,'label',w.label,'status',w.status,'revision',w.revision,
           'objective',w.objective,'objective_media_type',w.objective_media_type,
           'created_at',w.created_at,'parent_id',w.parent_id,'paused',w.paused,
           'ai',w.ai,'cost',w.cost,'data',jsonb_build_object(
             'time',w.data->'time','pause_reasons',w.data->'pause_reasons',
             'plan_skipped',w.data->'plan_skipped',
             'objective_blocker',w.data->'objective_blocker',
             'awaiting_reply',CASE WHEN jsonb_typeof(w.data->'awaiting_reply')='object'
               THEN '{}'::jsonb END)) AS summary,
           CASE WHEN bool_and(t.finished_at IS NOT NULL AND t.finished_at >= t.started_at)
             THEN sum(extract(epoch FROM t.finished_at-t.started_at))::float8 END AS seconds
         FROM public.work w JOIN public.agents a ON a.id=w.agent_id AND a.deleted_at IS NULL
         LEFT JOIN public.work_attempts t ON t.work_id=w.id
         WHERE w.project_task_id=$1 AND w.deleted_at IS NULL
         ", include_str!("project_scope.sql"), "
         GROUP BY w.id ORDER BY w.created_at,w.id",
    ))
    .bind(task)
    .bind(user)
    .bind(manage_all && user.is_some())
    .bind(agent)
    .bind(scope)
    .fetch_all(&mut *db)
    .await?;
    let ids = rows.iter().map(|row| row.id).collect::<Vec<_>>();
    let mut report = super::native_cost::project_costs(db, &ids).await?;
    let duration: Option<f64> = rows.iter().map(|row| row.seconds).sum();
    report["duration_seconds"] = json!(duration);
    if duration.is_none() {
        report["missing_evidence"] = json!(true);
    }
    report["works"] = Value::Array(
        rows.into_iter()
            .map(|row| {
                let mut work = super::native_read::public(row.summary);
                work["resource_uri"] = json!(format!("galaris://work/{}", row.id));
                work["data"] = json!({
                    "time": work["data"]["time"],
                    "pause_reasons": work["data"]["pause_reasons"]
                });
                work
            })
            .collect(),
    );
    Ok(report)
}

/// Reauthorize only the linked Work identities disclosed by the original report.
pub(crate) async fn authorize_project_report(
    db: &mut PgConnection,
    agent: i32,
    task: i32,
    ids: &[Uuid],
) -> Result<(), crate::app::inference::contracts::InferenceError> {
    use crate::app::inference::contracts::InferenceError;
    let scope = agent_access(db, agent)
        .await.map_err(|_| InferenceError::Storage)?
        .ok_or(InferenceError::Forbidden)?;
    let rows: Vec<Uuid> = sqlx::query_scalar(concat!(
        "SELECT w.id FROM public.work w
         JOIN public.agents a ON a.id=w.agent_id AND a.deleted_at IS NULL
         WHERE w.project_task_id=$1 AND w.deleted_at IS NULL ",
        include_str!("project_scope.sql"),
        " AND w.id=ANY($6) ORDER BY w.id FOR SHARE OF w,a"
    ))
    .bind(task)
    .bind(None::<i32>)
    .bind(false)
    .bind(agent)
    .bind(scope)
    .bind(ids)
    .fetch_all(db)
    .await.map_err(|_| InferenceError::Storage)?;
    (rows.len() == ids.len()).then_some(()).ok_or(InferenceError::Forbidden)
}

/// Only the newly admitted draft may enter the initial Work queue. The worker
/// sees the request and its project attribution together after commit.
pub(crate) async fn enqueue_project_work(
    db: &mut PgConnection,
    launch: crate::app::project::work::Launch,
) -> Result<(), sqlx::Error> {
    sqlx::query_scalar::<_, Uuid>(
        "UPDATE public.work
         SET data = jsonb_set(data, '{native_initial}', $4)
         WHERE id=$1 AND project_task_id=$2 AND requester_user_id=$3
           AND status='CREATE' AND NOT paused AND attempt_count=0
           AND NOT (data ? 'native_initial')
         RETURNING id",
    )
    .bind(launch.work)
    .bind(launch.task)
    .bind(launch.user)
    .bind(json!({"user":launch.user, "role":launch.role}))
    .fetch_one(db)
    .await?;
    Ok(())
}
