//! Human admission into the native Process worker. The agent can be the
//! execution identity of a human-owned definition without owning a share.
use super::{
    execution_plan::Plan,
    metrics,
    scheduled_admission::{self, Definition, Human},
};
use crate::core::{
    authorize,
    http::{ApiError, AppState, localized},
    params,
    user::Actor,
};
use axum::{
    Json, Router,
    extract::{Path, State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode},
    routing::post,
};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

mod access;
pub(super) use access::{authorize_launch, check_plan, check_requester, still_allowed, work_allowed};

/// Only interactive, user-authorized launches can request human answers,
/// execute calculations or delegate Work on the requester's behalf.
pub(super) fn interactive(snapshot: &Value) -> bool {
    snapshot["http_dispatch_runtime"] == "rust" || conversation(snapshot)
}

pub(super) fn conversation(snapshot: &Value) -> bool {
    snapshot["http_dispatch_runtime"].is_null() && with_dossier(snapshot)
}

pub(super) fn with_dossier(snapshot: &Value) -> bool {
    snapshot["mcp_dispatch_runtime"] == "rust"
        && snapshot["native_dossier"].is_string()
        && snapshot["native_participant"].is_i64()
        && snapshot["native_work_requester"] == snapshot["native_participant"]
}

type Tx<'a> = Transaction<'a, Postgres>;
const LAUNCH: &[&str] = &["PROCESS_LAUNCH", "PROCESS_ADMIN"];

pub(super) fn routes() -> Router<AppState> {
    Router::new().route(
        "/api/processes/internal/definitions/{code}/runs",
        post(launch),
    )
}

#[derive(Deserialize)]
struct Request {
    agent_id: i32,
    #[serde(default)]
    input: Map<String, Value>,
    #[serde(default)]
    files: Vec<Value>,
    idempotency_key: Option<String>,
    start_event_id: Option<String>,
    actor_assignments: Option<Map<String, Value>>,
    bpmn_participant: Option<Value>,
}

fn invalid(message: &'static str) -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, message)
}

async fn launch(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(code): Path<String>,
    body: Result<Json<Request>, JsonRejection>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, LAUNCH).await?;
    let Json(req) = body.map_err(|_| invalid("Invalid Process launch"))?;
    if req
        .idempotency_key
        .as_deref()
        .is_some_and(|s| s.trim().starts_with("lab-process-case:"))
    {
        return Err(invalid("Reserved Process invocation identity"));
    }
    if req.agent_id <= 0
        || req.input.len() > 500
        || !req.files.is_empty()
        || req.actor_assignments.as_ref().is_some_and(|roles|
            roles.len() > 1024 || roles.values().any(|id| id != req.agent_id))
        || req.bpmn_participant.is_some()
    {
        return Err(invalid("Unsupported Process launch options"));
    }
    let mut tx = state.pool.begin().await?;
    actor.lock_identity(&mut tx, &headers).await?;
    let (id, row, archived) =
        authorize_launch(&mut tx, &actor, &headers, &code, req.agent_id).await?;
    let workflow = row.workflow.clone();
    let receipt = admit_in(
        &mut tx,
        &actor,
        req.agent_id,
        id,
        row,
        &req.input,
        req.idempotency_key.as_deref(),
        req.start_event_id.as_deref(),
        None,
        archived,
        Some(&state),
        None,
        req.actor_assignments.as_ref().filter(|roles| !roles.is_empty()),
    )
    .await?;
    tx.commit().await?;
    if !receipt.deduplicated {
        metrics::run_started(&workflow, "galaris");
    }
    Ok(receipt.response(&headers, &workflow))
}

#[derive(sqlx::FromRow)]
pub(super) struct Receipt {
    pub(super) id: Uuid,
    status: String,
    engine_run_id: Option<String>,
    pub(super) deduplicated: bool,
    start_event_id: Option<String>,
    owned: bool,
}

impl Receipt {
    pub(super) fn response(self, headers: &HeaderMap, workflow: &str) -> (StatusCode, Json<Value>) {
        let message = localized(
            headers,
            [
                "Process started. Galaris tracking ID: ",
                "Processus lancé. Identifiant de suivi Galaris : ",
                "流程已启动。Galaris 跟踪编号：",
            ],
        );
        (
            StatusCode::ACCEPTED,
            Json(json!({
                "run_id":self.id,"status":self.status,"workflow_id":workflow,"tool":"galaris",
                "engine_run_id":self.engine_run_id,"deduplicated":self.deduplicated,
                "tracking_message":format!("{message}{}.",self.id)
            })),
        )
    }
}

async fn replay(
    tx: &mut Tx<'_>,
    user: i32,
    agent: i32,
    definition: i32,
    key: Option<&str>,
    fingerprint: Option<&str>,
    retry: Option<Uuid>,
    revision: Option<i64>,
    assignments: Option<&Map<String, Value>>,
) -> Result<Option<Receipt>, ApiError> {
    let window = if fingerprint.is_some() {
        const NAME: &str = "PROCESS_IDEMPOTENCY_WINDOW_SECONDS";
        let value = params::stored_value_in(&mut **tx, NAME).await?;
        let seconds = params::normalized_runtime_value(NAME, value.as_deref())
            .and_then(|v| v.parse::<i32>().ok())
            .ok_or_else(ApiError::internal)?;
        if seconds == 0 {
            return Ok(None);
        }
        seconds
    } else {
        0
    };
    // Admissions for this definition and launcher already share a transaction
    // advisory lock. A replay returns the committed receipt without changing
    // it. Taking the worker's row lock here would invert run -> identity.
    let prior:Option<Receipt>=sqlx::query_as(
        "SELECT id,status,engine_run_id,true AS deduplicated,launch_snapshot->>'start_event_id' AS start_event_id,
         coalesce(deleted_at IS NULL AND engine_code='galaris' AND requester_user_id=$3
           AND launch_snapshot->>'http_dispatch_runtime'='rust'
           AND (launch_snapshot->'http_actor_assignments') IS NOT DISTINCT FROM $9::jsonb
           AND (launch_snapshot->>'http_retry_source') IS NOT DISTINCT FROM $7::text
           AND (launch_snapshot#>>'{retry_checkpoint,revision}') IS NOT DISTINCT FROM $8::text,false) AS owned
         FROM public.process_runs WHERE launcher_agent_id=$1 AND process_id=$2
           AND (idempotency_key=$4 OR (content_fingerprint=$5 AND deleted_at IS NULL AND requester_user_id=$3
                 AND NOT starts_with(coalesce(idempotency_key,''),'lab-process-case:')
                 AND (launch_snapshot->>'http_retry_source') IS NOT DISTINCT FROM $7::text
                 AND (launch_snapshot#>>'{retry_checkpoint,revision}') IS NOT DISTINCT FROM $8::text
                 AND created_at>=clock_timestamp()-$6::integer*interval '1 second'))
         ORDER BY created_at DESC,id DESC LIMIT 1"
    ).bind(agent).bind(definition).bind(user).bind(key).bind(fingerprint).bind(window)
        .bind(retry.map(|id|id.to_string())).bind(revision.map(|n|n.to_string()))
        .bind(assignments.map(sqlx::types::Json)).fetch_optional(&mut **tx).await?;
    if prior.as_ref().is_some_and(|receipt| !receipt.owned) {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "This invocation belongs to a different launch context.",
        ));
    }
    Ok(prior)
}

pub(super) async fn admit(
    tx: &mut Tx<'_>,
    actor: &Actor,
    agent: i32,
    definition: i32,
    row: Definition,
    input: &Map<String, Value>,
    key: Option<&str>,
    start: Option<&str>,
    retry: Option<Uuid>,
    archived: bool,
) -> Result<Receipt, ApiError> {
    admit_in(
        tx, actor, agent, definition, row, input, key, start, retry, archived, None, None, None,
    )
    .await
}

pub(super) async fn admit_in(
    tx: &mut Tx<'_>,
    actor: &Actor,
    agent: i32,
    definition: i32,
    row: Definition,
    input: &Map<String, Value>,
    key: Option<&str>,
    start: Option<&str>,
    retry: Option<Uuid>,
    archived: bool,
    http: Option<&AppState>,
    review: Option<super::native_retry::Review<'_>>,
    assignments: Option<&Map<String, Value>>,
) -> Result<Receipt, ApiError> {
    if key.is_some_and(|s| s.chars().count() > 255 || s.contains('\0'))
        || start.is_some_and(|s| !(1..=255).contains(&s.chars().count()))
    {
        return Err(invalid("Invalid Process invocation"));
    }
    let key = key.map(str::trim).filter(|k| !k.is_empty());
    if let Some(key) = key
        && ([
            "calendar-trigger:",
            "bpmn-message:",
            "bpmn-signal:",
            "bpmn-parallel-start:",
        ]
        .iter()
        .any(|prefix| key.starts_with(*prefix))
            || (key.starts_with("retry:") && retry.is_none()))
    {
        return Err(invalid("Reserved Process invocation identity"));
    }
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(format!("galaris-process-admit:{agent}:{definition}"))
        .execute(&mut **tx)
        .await?;
    let revision = review.map(|r| r.revision);
    if key.is_some()
        && let Some(receipt) = replay(
            tx,
            actor.user.id,
            agent,
            definition,
            key,
            None,
            retry,
            revision,
            assignments,
        )
        .await?
    {
        if start.is_some() && start != receipt.start_event_id.as_deref() {
            return Err(invalid(
                "This invocation already selected a different Start Event",
            ));
        }
        return Ok(receipt);
    }
    if archived {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "This process is archived",
        ));
    }
    let xml = row
        .xml
        .as_deref()
        .ok_or_else(|| invalid("Missing Process definition"))?;
    let unsupported = || invalid("Unsupported native Process plan");
    let mut graph =
        super::bpmn_linear_compiler::compile_for_execution(xml).ok_or_else(unsupported)?;
    if let Some(roles) = assignments {
        for (role, requested) in roles {
            if requested != agent || !graph["nodes"].as_array().is_some_and(|nodes| {
                nodes.iter().any(|n| n["kind"] == "task" && n["config"]["actor"] == role.as_str())
            }) {
                return Err(unsupported());
            }
            let actor = graph["actors"].as_array_mut()
                .and_then(|actors| actors.iter_mut().find(|a| a["id"] == role.as_str()))
                .ok_or_else(unsupported)?;
            if actor["kind"] != "agent" || !actor["agent_id"].is_null() && actor["agent_id"] != agent {
                return Err(unsupported());
            }
            actor["agent_id"] = json!(agent);
        }
    }
    let checkpoint = if let Some(review) = review {
        Some(review.checkpoint(tx, &graph).await?)
    } else {
        None
    };
    let plan = if checkpoint.is_some() {
        None
    } else {
        Plan::for_requester(&graph, agent, actor.user.id)
    };
    if assignments.is_some() && !plan.as_ref().is_some_and(Plan::managed_tasks) {
        return Err(unsupported());
    }
    let (selected, supplied) = if let Some(plan) = &plan {
        if key.is_some_and(|k| k.starts_with("lab-process-case:"))
            && plan.human_assignees().next().is_some()
        {
            return Err(invalid("Lab cannot dispatch human requests"));
        }
        (plan.start.as_str(), plan.input(input).map_err(invalid)?)
    } else if http.is_some() {
        if let Some(tail) = Plan::mixed(&graph) {
            check_plan(tx, actor, agent, &tail).await?;
        }
        super::rest_start::inputs(&graph, input, true, checkpoint.is_some())
            .ok_or_else(unsupported)?
    } else {
        return Err(unsupported());
    };
    if start.is_some_and(|s| s != selected) {
        return Err(invalid("Invalid Process Start Event"));
    }
    let mut data = json!({"process_id":definition,"input":supplied,"files":[]});
    if let Some(roles) = assignments {
        data["actor_assignments"] = json!(roles);
    }
    if let Some(checkpoint) = &checkpoint {
        data["retry_checkpoint"] = checkpoint.clone();
    }
    if let Some(start) = start {
        data["start_event_id"] = json!(start);
    }
    use sha2::{Digest, Sha256};
    let fingerprint = hex::encode(Sha256::digest(data.to_string()));
    if key.is_none()
        && let Some(receipt) = replay(
            tx,
            actor.user.id,
            agent,
            definition,
            None,
            Some(&fingerprint),
            retry,
            revision,
            assignments,
        )
        .await?
    {
        return Ok(receipt);
    }
    let mut origin = json!({"http_dispatch_runtime":"rust","http_role_id":actor.role_id,
        "native_work_requester":actor.user.id});
    if let Some(roles) = assignments {
        origin["http_actor_assignments"] = json!(roles);
    }
    if let Some(source) = retry {
        origin["http_retry_source"] = json!(source);
    }
    if let Some(checkpoint) = checkpoint {
        origin["retry_checkpoint"] = checkpoint;
    }
    let human = Human {
        user: actor.user.id,
        provided: input,
        fingerprint: &fingerprint,
    };
    let Some(plan) = plan else {
        let id = super::rest_start::admit(
            tx,
            agent,
            definition,
            row,
            graph,
            supplied,
            key,
            origin,
            super::rest_start::Launcher::Http(
                human,
                http.ok_or_else(unsupported)?.encryption.as_deref(),
            ),
        )
        .await?;
        return Ok(Receipt {
            id,
            status: "running".into(),
            engine_run_id: Some(id.to_string()),
            deduplicated: false,
            start_event_id: None,
            owned: true,
        });
    };
    check_plan(tx, actor, agent, &plan).await?;
    let id = scheduled_admission::enqueue(
        tx,
        agent,
        definition,
        row,
        plan,
        graph,
        supplied,
        key,
        origin,
        None,
        Some(human),
    )
    .await
    .map_err(|e| match e {
        scheduled_admission::Error::Storage(e) => ApiError::from(e),
        _ => invalid("Unsupported native Process plan"),
    })?;
    Ok(Receipt {
        id,
        status: "queued".into(),
        engine_run_id: None,
        deduplicated: false,
        start_event_id: None,
        owned: true,
    })
}
