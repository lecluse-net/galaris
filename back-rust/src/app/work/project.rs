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
    let accounts = sqlx::query_as::<_, (i32, i32)>(
        "SELECT c.id,s.id FROM public.connections c
         JOIN public.services s ON s.id=c.service_id
         WHERE s.code='work' AND c.agent_id=$1 AND c.active LIMIT 2 FOR SHARE OF c,s",
    )
    .bind(agent)
    .fetch_all(&mut *db)
    .await?;
    let [(connection, service)] = accounts.as_slice() else {
        return Ok(None);
    };
    let get = Capability {
        name: "work_get",
        kind: Kind::Tool,
        default: State::Enabled,
        native: true,
    };
    match capabilities::resolve(db, *connection, *service, get).await {
        Ok(result) if result.effective_state == State::Enabled => {
            let scope: Option<String> = sqlx::query_scalar(
                "SELECT coalesce(param_value,'personal') FROM connection_params
                 WHERE connection_id=$1 AND param_name='services.management_scope' FOR SHARE",
            )
            .bind(connection)
            .fetch_optional(db)
            .await?;
            Ok(Some(scope.unwrap_or_else(|| "personal".into())))
        }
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
    let linked: Option<Option<i32>> = sqlx::query_scalar(
        "SELECT w.project_task_id FROM public.work w
         JOIN public.agents a ON a.id=w.agent_id AND a.deleted_at IS NULL
         WHERE w.id=$1 AND w.deleted_at IS NULL
           AND (a.user_id=$2 OR $3 OR w.agent_id=$4 OR w.requester_agent_id=$4
             OR $5='all' OR ($5='team' AND EXISTS(
                 SELECT FROM agent_teams own JOIN agent_teams peer USING(team_id)
                 JOIN agent_groups g ON g.id=own.team_id AND g.deleted_at IS NULL
                 WHERE own.agent_id=$4 AND peer.agent_id=w.agent_id)))
         FOR UPDATE OF w FOR SHARE OF a",
    )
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
    label: String,
    status: String,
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
    let rows = sqlx::query_as::<_, Evidence>(
        "SELECT w.id,w.label,w.status::text AS status,
           CASE WHEN bool_and(t.finished_at IS NOT NULL AND t.finished_at >= t.started_at)
             THEN sum(extract(epoch FROM t.finished_at-t.started_at))::float8 END AS seconds
         FROM public.work w JOIN public.agents a ON a.id=w.agent_id AND a.deleted_at IS NULL
         LEFT JOIN public.work_attempts t ON t.work_id=w.id
         WHERE w.project_task_id=$1 AND w.deleted_at IS NULL
           AND (a.user_id=$2 OR $3 OR w.agent_id=$4 OR w.requester_agent_id=$4
             OR $5='all' OR ($5='team' AND EXISTS(
                 SELECT FROM agent_teams own JOIN agent_teams peer USING(team_id)
                 JOIN agent_groups g ON g.id=own.team_id AND g.deleted_at IS NULL
                 WHERE own.agent_id=$4 AND peer.agent_id=w.agent_id)))
         GROUP BY w.id ORDER BY w.created_at,w.id",
    )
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
                json!({
                    "id":row.id,"label":row.label,"status":row.status,
                    "resource_uri":format!("galaris://work/{}",row.id)
                })
            })
            .collect(),
    );
    Ok(report)
}
