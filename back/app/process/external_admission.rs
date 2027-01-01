//! Human n8n launch. Persist the provider request and its job atomically.
//! Only the durable dispatcher contacts the external Service.
use axum::{
    Json, Router,
    extract::{State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode},
    routing::post,
};
use serde_json::{Value, json};
use sqlx::{PgConnection, Postgres, Transaction};
use uuid::Uuid;

use super::{external_callback, external_definitions::missing_agent, metrics};
use crate::{
    app::process::capabilities::external as n8n,
    core::{
        http::{ApiError, AppState, localized},
        params,
        user::{Actor, random_token},
    },
};

mod external_inputs;
#[cfg(target_os = "linux")]
pub(super) mod external_resources;
mod retry;
#[cfg(all(test, galaris_server))]
#[path = "tests/external_admission/mod.rs"]
mod tests;
pub(super) mod wait;

use external_inputs::Request;

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/processes/runs", post(create))
        .route("/api/processes/runs/{run_id}/retry", post(retry::retry))
}

type Tx<'a> = Transaction<'a, Postgres>;

pub(super) async fn eligible(
    db: &mut PgConnection,
    agent: i32,
    workflow: &str,
) -> Result<Option<(i32, String)>, sqlx::Error> {
    let engine = crate::app::process::capabilities::engines::lock_by_code(db, "n8n").await?;
    sqlx::query_as(
        "SELECT d.id,d.label FROM public.process_definitions d

         WHERE d.service_id=$3 AND d.agent_id=$1 AND d.engine_process_id=$2 AND d.code IS NULL
           AND NOT d.archived AND d.deleted_at IS NULL FOR SHARE OF d",
    )
    .bind(agent)
    .bind(workflow).bind(engine)
    .fetch_optional(db)
    .await
}

async fn create(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    body: Result<Json<Request>, JsonRejection>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let mut tx = state.pool.begin().await?;
    let (global, _) = super::run_access::Grants::pin(&mut tx, &actor, &headers, &["PROCESS_LAUNCH"])
        .await?
        .management();
    let Json(req) = body
        .map_err(|_| ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid process launch"))?;
    let receipt = req.launch(&mut tx, &actor, &headers, global).await?;
    tx.commit().await?;
    if !receipt.deduplicated {
        metrics::run_started(&req.workflow_id, n8n::SERVICE_CODE);
    }
    Ok(accepted(&headers, &req, receipt))
}

impl Request {
    async fn launch(
        &self,
        tx: &mut Tx<'_>,
        actor: &Actor,
        headers: &HeaderMap,
        global: bool,
    ) -> Result<Receipt, ApiError> {
        let agent = self.agent_id;
        if !crate::app::agent::lock_managed(tx, agent, actor.user.id, global).await? {
            return Err(missing_agent(headers));
        }
        self.validate_external()?;
        let (definition, label) = eligible(tx, agent, &self.workflow_id)
            .await?
            .ok_or_else(|| {
                let prefix = localized(
                    headers,
                    [
                        "Workflow is not allowed for this agent: ",
                        "Le workflow n’est pas autorisé pour cet agent : ",
                        "此智能体无权使用工作流：",
                    ],
                );
                ApiError::new(
                    StatusCode::FORBIDDEN,
                    format!("{prefix}{}", self.workflow_id),
                )
            })?;
        // Serialize content-window lookups too. The partial unique index only
        // protects explicit identities, and does not cover launches without a key.
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
            .bind(format!("galaris-process-admit:{agent}:{definition}"))
            .execute(&mut **tx)
            .await?;
        let receipt = admit(tx, actor, self, definition, &label, None).await?;
        // Both deduplication paths and the unique-index race return a locked
        // receipt. An invocation identity alone never authorizes another Work.
        let attach = self.wait_for_completion && self.work_id.is_some() && !receipt.attached;
        if receipt.deduplicated {
            if receipt.requester_user_id != Some(actor.user.id)
                || receipt.work_id != self.work_id
                || !receipt.bound
            {
                return Err(ApiError::new(
                    StatusCode::CONFLICT,
                    "This invocation belongs to a different launch context.",
                ));
            }
            if let Some(work) = self.work_id {
                lock_work(tx, actor, work, agent, !attach).await?;
                if attach
                    && validate_origin(tx, work, agent).await?.map(|o| o.2)
                        != receipt.caller_node_attempt_id
                {
                    return Err(ApiError::new(
                        StatusCode::CONFLICT,
                        "The calling activity has changed.",
                    ));
                }
            }
        }
        if attach {
            wait::ensure(tx, receipt.id, agent, &label).await?;
        }
        Ok(receipt)
    }
}

fn accepted(headers: &HeaderMap, req: &Request, receipt: Receipt) -> (StatusCode, Json<Value>) {
    let id = receipt.id;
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
            "run_id":id,"status":receipt.status,"workflow_id":req.workflow_id,
            "tool":n8n::SERVICE_CODE,"engine_run_id":receipt.engine_run_id,
            "deduplicated":receipt.deduplicated,"tracking_message":format!("{message}{id}.")
        })),
    )
}

#[derive(sqlx::FromRow)]
struct Receipt {
    id: Uuid,
    requester_user_id: Option<i32>,
    work_id: Option<Uuid>,
    caller_node_attempt_id: Option<Uuid>,
    attached: bool,
    bound: bool,
    status: String,
    engine_run_id: Option<String>,
    deduplicated: bool,
}

async fn by_key(
    db: &mut PgConnection,
    agent: i32,
    definition: i32,
    key: &str,
    previous: Option<&str>,
) -> Result<Option<Receipt>, ApiError> {
    Ok(sqlx::query_as(
        "SELECT id,requester_user_id,work_id,caller_node_attempt_id,status,engine_run_id,true AS deduplicated,
                (await_work_id IS NOT NULL OR await_resolved_at IS NOT NULL) AS attached,
                launch_snapshot->>'external_dispatch_work_id' IS NOT DISTINCT FROM work_id::text AS bound
         FROM public.process_runs
         WHERE launcher_agent_id=$1 AND process_id=$2
          AND (idempotency_key=$3 OR (idempotency_key=$4
              AND launch_snapshot->>'external_dispatch_retry_source' IS NULL
              AND launch_snapshot->>'goal_cycle' IS NULL
              AND launch_snapshot->>'calendar_trigger' IS NULL
              AND launch_snapshot->>'mcp_request' IS NULL
              AND requester_user_id IS NOT NULL))
          AND engine_code='n8n' AND deleted_at IS NULL
         ORDER BY (idempotency_key=$3) DESC LIMIT 1 FOR UPDATE",
    )
    .bind(agent)
    .bind(definition)
    .bind(key)
    .bind(previous)
    .fetch_optional(db)
    .await?)
}

async fn by_content(
    db: &mut PgConnection,
    agent: i32,
    definition: i32,
    fingerprint: &str,
) -> Result<Option<Receipt>, ApiError> {
    const NAME: &str = "PROCESS_IDEMPOTENCY_WINDOW_SECONDS";
    let stored = params::stored_value_in(&mut *db, NAME).await?;
    let window = params::normalized_runtime_value(NAME, stored.as_deref())
        .and_then(|v| v.parse::<i32>().ok())
        .ok_or_else(ApiError::internal)?;
    if window == 0 {
        return Ok(None);
    }
    Ok(sqlx::query_as(
        "SELECT id,requester_user_id,work_id,caller_node_attempt_id,status,engine_run_id,true AS deduplicated,
                (await_work_id IS NOT NULL OR await_resolved_at IS NOT NULL) AS attached,
                launch_snapshot->>'external_dispatch_work_id' IS NOT DISTINCT FROM work_id::text AS bound
         FROM public.process_runs
         WHERE launcher_agent_id=$1 AND process_id=$2 AND content_fingerprint=$3
           AND engine_code='n8n' AND deleted_at IS NULL
           AND created_at>=clock_timestamp()-$4::integer*interval '1 second'
         ORDER BY created_at DESC,id DESC LIMIT 1 FOR UPDATE",
    )
    .bind(agent)
    .bind(definition)
    .bind(fingerprint)
    .bind(window)
    .fetch_optional(db)
    .await?)
}

async fn admit(
    tx: &mut Tx<'_>,
    actor: &Actor,
    req: &Request,
    definition: i32,
    label: &str,
    retry: Option<&retry::Source>,
) -> Result<Receipt, ApiError> {
    let agent = req.agent_id;
    let requested = req
        .idempotency_key
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let key = requested.map(|s| {
        if retry.is_some() {
            s.to_owned()
        } else {
            super::native_launch::public_key(s)
        }
    });
    let key = key.as_deref();
    // A public key can now share a prefix with an internal dispatch. Replay
    // old public receipts without accidentally attaching a scheduled run.
    let previous =
        requested.filter(|s| Some(*s) != key && s.chars().count() <= 255 && !s.contains('\0'));
    if let Some(key) = key
        && let Some(receipt) = by_key(tx, agent, definition, key, previous).await?
    {
        return Ok(receipt);
    }
    let id = Uuid::new_v4();
    let files = if req.files.is_empty() {
        vec![]
    } else {
        #[cfg(target_os = "linux")]
        {
            external_resources::files(tx, req, id).await?
        }
        #[cfg(not(target_os = "linux"))]
        {
            return Err(ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "Process file services are unavailable",
            ));
        }
    };
    let fingerprint = req.fingerprint(definition, &files).await?;
    if key.is_none()
        && let Some(receipt) = by_content(tx, agent, definition, &fingerprint).await?
    {
        return Ok(receipt);
    }
    let origin = if let Some(work) = req.work_id {
        lock_work(tx, actor, work, agent, false).await?;
        validate_origin(tx, work, agent).await?
    } else {
        None
    };
    let mut snapshot = req.snapshot(label, &files);
    if let Some(source) = retry {
        source.bind(&mut snapshot, origin)?;
    }
    snapshot["external_dispatch_runtime"] = json!("rust");
    snapshot["external_dispatch_role_id"] = json!(actor.role_id);
    snapshot["external_dispatch_work_id"] = json!(req.work_id);
    let inserted = sqlx::query(
        "INSERT INTO public.process_runs(
            id,process_id,launcher_agent_id,requester_user_id,work_id,
            parent_run_id,root_run_id,caller_node_attempt_id,launch_snapshot,
            engine_code,correlation_id,callback_token,input,idempotency_key,content_fingerprint)
         VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,'n8n',$10,$11,$12,$13,$14)
         ON CONFLICT(launcher_agent_id,process_id,idempotency_key)
            WHERE idempotency_key IS NOT NULL DO NOTHING",
    )
    .bind(id)
    .bind(definition)
    .bind(agent)
    .bind(actor.user.id)
    .bind(req.work_id)
    .bind(origin.map(|o| o.0))
    .bind(origin.map(|o| o.1))
    .bind(origin.map(|o| o.2))
    .bind(snapshot)
    .bind(format!("proc-{}", Uuid::new_v4().simple()))
    .bind(random_token::<42>()?)
    .bind(&req.input)
    .bind(key)
    .bind(&fingerprint)
    .execute(&mut **tx)
    .await?;
    if inserted.rows_affected() == 0 {
        let key = key.ok_or_else(ApiError::internal)?;
        return by_key(tx, agent, definition, key, previous).await?.ok_or_else(|| {
            ApiError::new(
                StatusCode::CONFLICT,
                "The invocation identity is no longer available",
            )
        });
    }
    let bytes = external_callback::limit(tx).await?;
    super::scheduled_admission::queue_start(
        tx,
        id,
        false,
        external_callback::clean(json!({"workflow_id":req.workflow_id}), bytes)?,
        external_callback::clean(json!({"service_code":n8n::SERVICE_CODE}), bytes)?,
        None,
    )
    .await?;
    Ok(Receipt {
        id,
        requester_user_id: Some(actor.user.id),
        work_id: req.work_id,
        caller_node_attempt_id: origin.map(|o| o.2),
        attached: false,
        bound: true,
        status: "queued".into(),
        engine_run_id: None,
        deduplicated: false,
    })
}

async fn lock_work(
    tx: &mut Tx<'_>,
    actor: &Actor,
    work: Uuid,
    agent: i32,
    replay: bool,
) -> Result<(), ApiError> {
    if !super::capabilities::work::ORIGIN.emit((tx, actor.user.id, actor.role_id, work, agent, replay))
        .await.map_err(super::capabilities::unavailable)??
    {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "Work is not available for this agent",
        ));
    }
    Ok(())
}

/// The caller has locked and authorized the Work. Check its current activity
/// before admission or attachment of a new wait.
async fn validate_origin(
    db: &mut PgConnection,
    work: Uuid,
    agent: i32,
) -> Result<Option<(Uuid, Uuid, Uuid)>, ApiError> {
    let Some((parent, root, caller, stopped)) = sqlx::query_as::<_, (Uuid, Uuid, Uuid, bool)>(
        "SELECT r.id,coalesce(r.root_run_id,r.id),a.id,
            (r.launcher_agent_id<>$2 OR r.engine_code<>'galaris' OR r.deleted_at IS NOT NULL
             OR r.status NOT IN ('running','waiting')
             OR r.engine_metadata#>>'{native,cancel_requested}' IS NOT DISTINCT FROM 'true'
             OR n.status NOT IN ('running','waiting','ready') OR n.finished_at IS NOT NULL
             OR a.finished_at IS NOT NULL OR a.status NOT IN ('started','accepted')
             OR EXISTS(SELECT FROM public.process_node_attempts newer
                       WHERE newer.node_run_id=n.id AND newer.number>a.number))
         FROM public.process_node_attempts a
         JOIN public.process_node_runs n ON n.id=a.node_run_id
         JOIN public.process_runs r ON r.id=n.run_id
         WHERE a.work_id=$1 ORDER BY a.created_at DESC LIMIT 1 FOR UPDATE OF r FOR SHARE OF n,a",
    )
    .bind(work)
    .bind(agent)
    .fetch_optional(&mut *db)
    .await?
    else {
        return Ok(None);
    };
    if stopped {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "The calling activity has stopped",
        ));
    }
    let cyclic: bool = sqlx::query_scalar(
        "WITH RECURSIVE ancestry(parent) AS (
           SELECT parent_run_id FROM public.process_runs WHERE id=$1
           UNION ALL SELECT r.parent_run_id FROM public.process_runs r
           JOIN ancestry a ON a.parent=r.id
         ) CYCLE parent SET cyclic USING path
         SELECT EXISTS(SELECT FROM ancestry WHERE cyclic)",
    )
    .bind(parent)
    .fetch_one(db)
    .await?;
    if cyclic {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Cyclic Process ancestry",
        ));
    }
    Ok(Some((parent, root, caller)))
}
