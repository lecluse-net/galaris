//! Install a validated initial PLAN skeleton under the active scheduler lease.

use std::io::{BufRead, Write};

use galaris_database::{
    Connection, Error, Postgres, Row, Settings, Transaction, query, query_scalar, sanitize_jsonb,
};
use galaris_runtime_protocol::{receive, send};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{plan_activation, plan_advancement, plan_collection, plan_finalization, plan_group, plan_materialization, plan_recovery};

#[derive(Deserialize)]
struct Startup {
    database: Settings,
}

#[derive(Deserialize)]
struct Install {
    task: String,
    lease: String,
    revision: i32,
    objective: Option<String>,
    base_cost: f64,
    cost: f64,
    plan: Value,
    result_contract: Value,
    actor: Option<i32>,
}

enum Request {
    Install(Install),
    Activate(plan_activation::Activate),
    AdvanceLeaf(plan_advancement::AdvanceLeaf),
    SpliceBlockedRecovery(plan_recovery::SpliceBlockedRecovery),
    ActivateInitialGroup(plan_group::ActivateInitialGroup),
    InitializeCollectionWave(plan_collection::InitializeCollectionWave),
    AdvanceCollectionWave(plan_collection::AdvanceCollectionWave),
    FinalizePlanSuccess(plan_finalization::FinalizePlanSuccess),
    Materialize(plan_materialization::Materialize),
}

impl Request {
    fn decode(value: Value) -> Result<Self, &'static str> {
        match value.get("operation").and_then(Value::as_str) {
            Some("initialize_collection_wave") => {
                let request: plan_collection::InitializeCollectionWave = serde_json::from_value(value)
                    .map_err(|_| "invalid initial Task PLAN collection wave")?;
                if !request.validate() {
                    return Err("invalid initial Task PLAN collection wave payload");
                }
                Ok(Self::InitializeCollectionWave(request))
            }
            Some("advance_collection_wave") => {
                let request: plan_collection::AdvanceCollectionWave = serde_json::from_value(value)
                    .map_err(|_| "invalid next Task PLAN collection wave")?;
                if !request.validate() {
                    return Err("invalid next Task PLAN collection wave payload");
                }
                Ok(Self::AdvanceCollectionWave(request))
            }
            Some("finalize_plan_success") => {
                let request: plan_finalization::FinalizePlanSuccess = serde_json::from_value(value)
                    .map_err(|_| "invalid Task PLAN success finalization")?;
                if !request.validate() {
                    return Err("invalid Task PLAN success finalization payload");
                }
                Ok(Self::FinalizePlanSuccess(request))
            }
            Some(operation @ ("activate_initial_group" | "activate_initial_branch")) => {
                let recursive = operation == "activate_initial_branch";
                let request: plan_group::ActivateInitialGroup = serde_json::from_value(value)
                    .map_err(|_| "invalid initial Task PLAN group activation")?;
                if !request.validate(recursive) {
                    return Err("invalid initial Task PLAN group activation payload");
                }
                Ok(Self::ActivateInitialGroup(request))
            }
            Some(operation @ ("materialize_children" | "materialize_initial_descendants")) => {
                let descendants = operation == "materialize_initial_descendants";
                let request: plan_materialization::Materialize = serde_json::from_value(value)
                    .map_err(|_| "invalid Task plan materialization")?;
                if !request.validate(descendants) {
                    return Err("invalid Task plan materialization payload");
                }
                Ok(Self::Materialize(request))
            }
            Some("activate_leaf") => {
                let request: plan_activation::Activate = serde_json::from_value(value)
                    .map_err(|_| "invalid Task leaf activation")?;
                if !request.validate() {
                    return Err("invalid Task leaf activation payload");
                }
                Ok(Self::Activate(request))
            }
            Some("advance_leaf") => {
                let request: plan_advancement::AdvanceLeaf = serde_json::from_value(value)
                    .map_err(|_| "invalid Task PLAN adjacent leaf advancement")?;
                if !request.validate() {
                    return Err("invalid Task PLAN adjacent leaf advancement payload");
                }
                Ok(Self::AdvanceLeaf(request))
            }
            Some("splice_blocked_recovery") => {
                let request: plan_recovery::SpliceBlockedRecovery = serde_json::from_value(value)
                    .map_err(|_| "invalid Task PLAN blocked recovery splice")?;
                if !request.validate() {
                    return Err("invalid Task PLAN blocked recovery splice payload");
                }
                Ok(Self::SpliceBlockedRecovery(request))
            }
            None => {
                let mut request: Install = serde_json::from_value(value)
                    .map_err(|_| "invalid Task plan installation")?;
                if request.revision < 1
                    || request.base_cost < 0.0
                    || request.cost < 0.0
                    || !(request.base_cost + request.cost).is_finite()
                    || request.plan.get("cursor").and_then(Value::as_u64) != Some(0)
                    || !request.plan.get("steps").and_then(Value::as_array).is_some_and(|steps| !steps.is_empty())
                    || !request.result_contract.is_object()
                {
                    return Err("invalid initial Task plan payload");
                }
                sanitize_jsonb(&mut request.plan);
                sanitize_jsonb(&mut request.result_contract);
                Ok(Self::Install(request))
            }
            Some(_) => Err("unknown Task plan storage operation"),
        }
    }

    async fn apply(self, tx: &mut Transaction<'_, Postgres>) -> Result<Value, Error> {
        match self {
            Self::Install(request) => install(tx, &request).await,
            Self::Activate(request) => plan_activation::apply(tx, request).await,
            Self::AdvanceLeaf(request) => plan_advancement::apply(tx, request).await,
            Self::SpliceBlockedRecovery(request) => plan_recovery::apply(tx, request).await,
            Self::ActivateInitialGroup(request) => plan_group::apply(tx, request).await,
            Self::InitializeCollectionWave(request) => plan_collection::apply(tx, request).await,
            Self::AdvanceCollectionWave(request) => plan_collection::advance(tx, request).await,
            Self::FinalizePlanSuccess(request) => plan_finalization::apply(tx, request).await,
            Self::Materialize(request) => plan_materialization::apply(tx, request).await,
        }
    }
}

/// Same validated PLAN writes for the in-process standalone coordinator. The
/// caller owns commit, rollback, and the task's current claim.
pub(super) async fn apply_operation(tx: &mut Transaction<'_, Postgres>, operation: Value) -> Result<Value, Error> {
    Request::decode(operation).map_err(|message| Error::Protocol(message.into()))?.apply(tx).await
}

const LOCK_TASK: &str = "
    SELECT t.revision, t.cost,
           coalesce(t.plan <> 'null'::jsonb, false) AS initialized,
           coalesce(t.plan = $4::text::jsonb AND t.data->'result_contract' = $5::text::jsonb,
                    false) AS same_plan
    FROM public.tasks t
    WHERE t.id = $1::text::uuid AND t.lease_token = $2::text::uuid
      AND t.objective IS NOT DISTINCT FROM $3::text
      AND t.status = 'PLAN' AND NOT t.paused AND NOT t.cancel_requested
      AND t.deleted_at IS NULL AND t.lease_expires_at > clock_timestamp()
    FOR NO KEY UPDATE";

pub(super) const LOCK_ATTEMPT: &str = "
    SELECT 1 FROM public.task_attempts a
    WHERE a.task_id = $1::text::uuid AND a.lease_token = $2::text::uuid
      AND a.phase = 'PLAN' AND a.status = 'CLAIMED' AND a.finished_at IS NULL
    FOR NO KEY UPDATE";

const INSTALL: &str = "
    UPDATE public.tasks t SET
      plan = $4::text::jsonb,
      data = (CASE WHEN jsonb_typeof(t.data) = 'object' THEN t.data ELSE '{}'::jsonb END)
             || jsonb_build_object('result_contract', $5::text::jsonb),
      cost = $6, revision = t.revision + 1, updated_at = clock_timestamp(),
      updated_by = coalesce($7, t.updated_by)
    WHERE t.id = $1::text::uuid AND t.lease_token = $2::text::uuid AND t.revision = $3
      AND t.lease_expires_at > clock_timestamp()
    RETURNING t.revision";

async fn install(tx: &mut Transaction<'_, Postgres>, request: &Install) -> Result<Value, Error> {
    let plan = request.plan.to_string();
    let contract = request.result_contract.to_string();
    let next_cost = request.base_cost + request.cost;
    let Some(task) = query(LOCK_TASK)
        .bind(&request.task)
        .bind(&request.lease)
        .bind(&request.objective)
        .bind(&plan)
        .bind(&contract)
        .fetch_optional(&mut **tx)
        .await?
    else {
        return Ok(json!({"state": "stale"}));
    };
    // Keep Task -> Attempt lock order, shared with scheduler settlement.
    let active = query_scalar::<_, i32>(LOCK_ATTEMPT)
        .bind(&request.task)
        .bind(&request.lease)
        .fetch_optional(&mut **tx)
        .await?
        .is_some();
    if !active {
        return Ok(json!({"state": "stale"}));
    }
    let revision: i32 = task.try_get("revision")?;
    let cost: f64 = task.try_get("cost")?;
    if task.try_get::<bool, _>("initialized")? {
        let same = request.revision.checked_add(1) == Some(revision)
            && task.try_get::<bool, _>("same_plan")?
            && cost == next_cost;
        if same {
            let live = query_scalar::<_, bool>(
                "SELECT lease_expires_at > clock_timestamp() FROM public.tasks
                 WHERE id = $1::text::uuid",
            )
            .bind(&request.task)
            .fetch_one(&mut **tx)
            .await?;
            if live {
                return Ok(json!({"state": "replayed"}));
            }
        }
        return Ok(json!({"state": "stale"}));
    }
    if revision != request.revision || cost != request.base_cost {
        return Ok(json!({"state": "stale"}));
    }
    let written = query_scalar::<_, i32>(INSTALL)
        .bind(&request.task)
        .bind(&request.lease)
        .bind(revision)
        .bind(plan)
        .bind(contract)
        .bind(next_cost)
        .bind(request.actor.filter(|actor| *actor != 0))
        .fetch_optional(&mut **tx)
        .await?;
    if written.is_some() {
        crate::plan_leaf_execution::record_install(tx, &request.task, &request.lease).await?;
        Ok(json!({"state": "installed"}))
    } else {
        Ok(json!({"state": "stale"}))
    }
}

pub fn run(input: &mut impl BufRead, output: &mut impl Write) -> Result<(), String> {
    let owner: Startup = serde_json::from_value(receive(input)?)
        .map_err(|_| "invalid Task plan storage configuration")?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| "could not start Task plan storage")?;
    let mut connection =
        match runtime.block_on(owner.database.connect_for_write("galaris-task-plan")) {
            Ok(connection) => connection,
            Err(message) => {
                send(output, json!({"kind": "error", "message": message}))?;
                return Ok(());
            }
        };
    send(output, json!({"kind": "ready"}))?;
    while !input
        .fill_buf()
        .map_err(|_| "could not read Task plan input")?
        .is_empty()
    {
        let request = Request::decode(receive(input)?)?;
        let outcome = runtime.block_on(async {
            let mut tx = connection.begin().await?;
            match request.apply(&mut tx).await {
                Ok(result) => {
                    if matches!(result["state"].as_str(), Some("installed" | "activated" | "materialized")) {
                        tx.commit().await?;
                    } else {
                        tx.rollback().await?;
                    }
                    Ok(result)
                }
                Err(error) => {
                    let _ = tx.rollback().await;
                    Err(error)
                }
            }
        });
        match outcome {
            Ok(result) => send(output, json!({"kind": "settled", "outcome": result}))?,
            Err(error) => {
                send(
                    output,
                    json!({"kind": "error", "message": owner.database.diagnostic(&error)}),
                )?;
                return Ok(());
            }
        }
    }
    Ok(())
}
