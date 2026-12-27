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
    snapshot["http_dispatch_runtime"] == "rust" || conversation(snapshot) || delegated(snapshot)
}

pub(super) fn delegated(snapshot: &Value) -> bool {
    snapshot["native_work_requester"].is_i64()
        && (snapshot["mcp_dispatch_runtime"] == "rust"
            && snapshot["mcp_request"].is_string()
            && snapshot["native_mcp_requester"] == snapshot["native_work_requester"]
            || (snapshot["calendar_dispatch_runtime"] == "rust"
                || snapshot["event_dispatch_runtime"] == "rust")
                && snapshot["native_scheduled_requester"] == snapshot["native_work_requester"])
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

/// Resolve only roles declared in the frozen graph. Authorization of each
/// resulting executor or recipient is separate from selecting its identity.
pub(super) fn assign(graph: &mut Value, assignments: Option<&Map<String, Value>>) -> Option<()> {
    for (role, requested) in assignments.into_iter().flatten() {
        let id = i32::try_from(requested.as_i64()?).ok().filter(|n| *n > 0)?;
        let actor = graph["actors"]
            .as_array_mut()?
            .iter_mut()
            .find(|actor| actor["id"] == role.as_str())?;
        let key = match actor["kind"].as_str()? {
            "agent" => "agent_id",
            "human" => "user_id",
            _ => return None,
        };
        if !actor[key].is_null() && actor[key] != id {
            return None;
        }
        actor[key] = json!(id);
    }
    Some(())
}

/// Keep internal replay keys disjoint from user input, while respecting the
/// existing varchar(255) and preserving ordinary keys already in the database.
pub(super) fn public_key(key: &str) -> String {
    use sha2::{Digest, Sha256};
    let prefixes = [
        "lab-process-case:",
        "retry:",
        "calendar-trigger:",
        "bpmn-message:",
        "bpmn-signal:",
        "bpmn-parallel-start:",
        "goal-cycle:",
        "conversation-preparation:",
        "request-sha256:",
    ];
    if key.chars().count() > 255
        || key.contains('\0')
        || prefixes.iter().any(|prefix| key.starts_with(*prefix))
    {
        format!("request-sha256:{:x}", Sha256::digest(key.as_bytes()))
    } else {
        key.to_owned()
    }
}

pub(super) async fn check_participant(
    tx: &mut Tx<'_>,
    definition: i32,
    row: &Definition,
    selection: &Value,
) -> Result<(), ApiError> {
    let sources = sqlx::query_scalar::<_, Option<Value>>(
        "SELECT bpmn_sources FROM public.process_definition_revisions WHERE process_id=$1 AND revision=$2",
    ).bind(definition).bind(row.revision).fetch_optional(&mut **tx).await?.flatten();
    let xml = row
        .xml
        .as_deref()
        .ok_or_else(|| invalid("Missing Process definition"))?;
    super::collaborations::check_participant(xml, sources.as_ref(), selection)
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
    let key = req
        .idempotency_key
        .as_deref()
        .map(str::trim)
        .map(public_key);
    if req.agent_id <= 0 {
        return Err(invalid("Invalid launching agent"));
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
        key.as_deref(),
        req.start_event_id.as_deref(),
        None,
        archived,
        Some(&state),
        None,
        req.actor_assignments.as_ref().filter(|roles| !roles.is_empty()),
        &req.files,
        req.bpmn_participant.as_ref(),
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
    participant: Option<&Value>,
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
           AND (launch_snapshot->'bpmn_participant') IS NOT DISTINCT FROM $10::jsonb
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
        .bind(assignments.map(sqlx::types::Json)).bind(participant).fetch_optional(&mut **tx).await?;
    if prior.as_ref().is_some_and(|receipt| !receipt.owned) {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "This invocation belongs to a different launch context.",
        ));
    }
    Ok(prior)
}

pub(super) async fn admit_in(
    tx: &mut Tx<'_>,
    actor: &Actor,
    agent: i32,
    definition: i32,
    mut row: Definition,
    input: &Map<String, Value>,
    key: Option<&str>,
    start: Option<&str>,
    retry: Option<Uuid>,
    archived: bool,
    http: Option<&AppState>,
    review: Option<super::native_retry::Review<'_>>,
    assignments: Option<&Map<String, Value>>,
    requested_files: &[Value],
    participant: Option<&Value>,
) -> Result<Receipt, ApiError> {
    if key.is_some_and(|s| s.chars().count() > 255 || s.contains('\0'))
        || start.is_some_and(|s| s.trim().is_empty())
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
            participant,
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
    let mut context = if let Some(id) = retry {
        let source: Value = sqlx::query_scalar("SELECT launch_snapshot FROM public.process_runs
            WHERE id=$1 AND process_id=$2 AND launcher_agent_id=$3 AND deleted_at IS NULL FOR SHARE")
            .bind(id).bind(definition).bind(agent).fetch_one(&mut **tx).await?;
        super::native_retry::restart_context(&source)
    } else {
        json!({})
    };
    super::native_retry::restore_entry(&mut row, &mut context)
        .ok_or_else(|| invalid("The original entry no longer exists in this revision"))?;
    let xml = row
        .xml
        .as_deref()
        .ok_or_else(|| invalid("Missing Process definition"))?;
    if let Some(participant) = participant {
        check_participant(tx, definition, &row, participant).await?;
    }
    let unsupported = || invalid("Unsupported native Process plan");
    // Only a caller-selected URI can authorize a copy from their file
    // browser. A definition default or event value is checked as an
    // ordinary resource under the agent and user grants instead.
    let requested_input = input;
    let selected_entry = super::signal_starts::projection::select(xml, start, &context)
        .map_err(|_| invalid("Unknown or ambiguous Process Start Event"))?;
    let mut graph = selected_entry.graph().ok_or_else(unsupported)?;
    let input = if selected_entry.supplied.is_empty() {
        input
    } else {
        &selected_entry.supplied
    };
    assign(&mut graph, assignments).ok_or_else(unsupported)?;
    let checkpoint = if let Some(review) = review {
        Some(review.checkpoint(tx, &graph).await?)
    } else {
        None
    };
    let plan = if http.is_some() && super::rest_start::direct(&graph) {
        None
    } else {
        Plan::for_requester(&graph, agent, actor.user.id)
    };
    let (selected, supplied) = if let Some(plan) = &plan {
        if key.is_some_and(|k| k.starts_with("lab-process-case:"))
            && plan.human_assignees().next().is_some()
        {
            return Err(invalid("Lab cannot dispatch human requests"));
        }
        (plan.start.as_str(), plan.input(input).map_err(invalid)?)
    } else if http.is_some() && super::rest_start::direct(&graph) {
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
    let files = super::launch_files::requests(requested_files, requested_input)
        .ok_or_else(|| invalid("Invalid Process file reference"))?;
    let mut data = json!({"process_id":definition,"input":supplied,"files":files});
    if let Some(participant) = participant {
        data["bpmn_participant"] = participant.clone();
    }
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
            participant,
        )
        .await?
    {
        return Ok(receipt);
    }
    let mut origin = json!({"http_dispatch_runtime":"rust","http_role_id":actor.role_id,
        "native_work_requester":actor.user.id});
    if let Some(participant) = participant {
        origin["bpmn_participant"] = participant.clone();
    }
    if let Some(roles) = assignments {
        origin["http_actor_assignments"] = json!(roles);
    }
    if !files.is_empty() {
        origin["files"] = Value::Array(files);
        origin["native_import"] = json!(true);
    }
    if let Some(source) = retry {
        if let Value::Object(fields) = context {
            origin
                .as_object_mut()
                .ok_or_else(unsupported)?
                .extend(fields);
        }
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
