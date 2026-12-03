//! One reconciliation step for an already admitted BPMN Python activity.
//! Process owns admission, the run lease, broker, and integration.

use std::io::{BufRead, Write};

use galaris_database::{Error, PgConnection, PgPool, Row, Settings, query, query_scalar};
use galaris_runtime_protocol::{receive, send};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::remote_python::{self, Endpoint, Fault, Observation, RemotePythonRunner, Status};
use crate::{bpmn_linear_compiler::direct_read_capability, execution_python_broker};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Target {
    pub run_id: String,
    pub occurrence_id: String,
    /// Proof of the existing Process worker lease, never a new claim.
    pub lease: Option<String>,
}

#[derive(Debug, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Step {
    Waiting { status: Status },
    Completed,
    Stopped { status: Status },
    Unsupported,
    Stale,
    Fault { code: Fault, retryable: bool },
}

impl From<Fault> for Step {
    fn from(code: Fault) -> Self {
        Self::Fault {
            code,
            retryable: code == Fault::RemotePythonUnreachable,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    Progress,
    Stop,
}

#[derive(Deserialize)]
struct Job {
    id: String,
    runner: String,
    created: String,
    values: Map<String, Value>,
    handles: Map<String, Value>,
    submitted: bool,
    #[serde(default)]
    stopped: bool,
    #[serde(default)]
    status: Option<Status>,
}

struct Checked {
    action: Action,
    source: String,
    raw: Value,
    job: Job,
    capability: Option<(String, String, String)>,
}

fn configured_activity(
    graph: &Value,
    node_key: &str,
    body_path: &Value,
) -> Option<(String, Option<(String, String, String)>)> {
    if !body_path.is_null() && !body_path.as_array().is_some_and(Vec::is_empty) {
        return None;
    }
    let mut matched = graph["nodes"]
        .as_array()?
        .iter()
        .filter(|node| node["id"] == node_key);
    let node = matched.next()?;
    if matched.next().is_some()
        || node["kind"] != "python"
        || !node["body"].is_null()
        || node["config"]["dataset_code"].as_bool().unwrap_or(false)
    {
        return None;
    }
    let capability = direct_read_capability(node["config"].get("capabilities"))?
        .map(|(alias, kind, operation)| (alias.to_owned(), kind.to_owned(), operation.to_owned()));
    Some((node["config"]["code"].as_str()?.to_owned(), capability))
}

fn calculation_values(values: &Map<String, Value>) -> bool {
    values.keys().all(|key| {
        matches!(
            key.as_str(),
            "input" | "input_files" | "output" | "output_files"
        )
    }) && values.get("input").is_some_and(Value::is_object)
        && values
            .get("output")
            .is_some_and(|value| value.as_object().is_some_and(Map::is_empty))
        && ["input_files", "output_files"].into_iter().all(|field| {
            values
                .get(field)
                .is_some_and(|value| value.as_array().is_some_and(Vec::is_empty))
        })
}

fn calculation_result(result: &Map<String, Value>) -> bool {
    result
        .keys()
        .all(|key| matches!(key.as_str(), "output" | "output_files"))
        && result.get("output").is_none_or(Value::is_object)
        && result
            .get("output_files")
            .is_none_or(|value| value.as_array().is_some_and(Vec::is_empty))
}

enum Check {
    Current(Checked),
    Finish(Step),
}

/// Lock the run before the occurrence, following existing Process order.
/// The caller commits both reads before any network request.
async fn inspect(
    db: &mut PgConnection,
    target: &Target,
    identity: &str,
    broker: bool,
) -> Result<Check, Error> {
    let finish = |step| Ok(Check::Finish(step));
    let Some(run) = query(
        "SELECT status, engine_metadata->'native' AS native,
                launch_snapshot#>'{definition,graph}' AS graph
         FROM public.process_runs
         WHERE id=$1::text::uuid AND engine_code='galaris' AND deleted_at IS NULL
         FOR UPDATE",
    )
    .bind(&target.run_id)
    .fetch_optional(&mut *db)
    .await?
    else {
        return finish(Step::Stale);
    };
    let run_status: &str = run.try_get("status")?;
    let native: Option<Value> = run.try_get("native")?;
    let Some(native) = native else {
        return finish(Step::Stale);
    };
    if matches!(run_status, "success" | "error" | "cancelled")
        || matches!(
            native["status"].as_str(),
            Some("success" | "error" | "cancelled")
        )
        || native["initialized"].as_bool() != Some(true)
    {
        return finish(Step::Stale);
    }
    let Some(node) = query(
        "SELECT node_key, status, context#>'{code_jobs,activity}' AS job,
                context->'body_path' AS body_path
         FROM public.process_node_runs
         WHERE id=$1::text::uuid AND run_id=$2::text::uuid AND started_at IS NOT NULL
         FOR UPDATE",
    )
    .bind(&target.occurrence_id)
    .bind(&target.run_id)
    .fetch_optional(&mut *db)
    .await?
    else {
        return finish(Step::Stale);
    };
    let status: &str = node.try_get("status")?;
    let stopping = status == "cancelling" && run_status != "queued"
        || matches!(status, "ready" | "waiting")
            && (native["cancel_requested"] == true || run_status == "cancelling");
    // The standalone worker owns both phases with a fence. Keep the
    // older Python engine's already-admitted cancellation operation valid.
    let requires_lease = !stopping || native["execution_profile"] == crate::execution_run::PROFILE;
    if requires_lease {
        let valid = if target
            .lease
            .as_deref()
            .is_some_and(|proof| native["lease"].as_str() == Some(proof))
            && let Some(expiration) = native["lease_until"].as_str()
        {
            query_scalar::<_, bool>("SELECT clock_timestamp() < $1::text::timestamptz")
                .bind(expiration)
                .fetch_one(&mut *db)
                .await?
        } else {
            false
        };
        if !valid {
            return finish(Step::Stale);
        }
    }
    let action = if stopping {
        Action::Stop
    } else if native["status"] == "running" && matches!(status, "ready" | "waiting") {
        Action::Progress
    } else {
        return finish(Step::Stale);
    };
    let Some(raw): Option<Value> = node.try_get("job")? else {
        return finish(Step::Unsupported);
    };
    let Ok(job) = serde_json::from_value::<Job>(raw.clone()) else {
        return finish(Fault::RemotePythonProtocol.into());
    };
    if !remote_python::canonical_id(&job.id) {
        return finish(Fault::RemotePythonProtocol.into());
    }
    let graph: Option<Value> = run.try_get("graph")?;
    let path: Option<Value> = node.try_get("body_path")?;
    let node_key: &str = node.try_get("node_key")?;
    let Some((source, capability)) = graph.as_ref().and_then(|graph| {
        configured_activity(graph, node_key, path.as_ref().unwrap_or(&Value::Null))
    }) else {
        return finish(Step::Unsupported);
    };
    let standalone = native["execution_profile"] == crate::execution_run::PROFILE;
    let handles_match = match &capability {
        None => job.handles.is_empty(),
        Some((alias, _, _)) => {
            standalone
                && (broker || action == Action::Stop)
                && job.handles.len() == 1
                && job
                    .handles
                    .get(alias)
                    .and_then(Value::as_str)
                    .is_some_and(remote_python::canonical_id)
        }
    };
    if !handles_match || !calculation_values(&job.values) {
        return finish(Step::Unsupported);
    }
    // A durable physical receipt remains valid after a runner moves. Only
    // an unsettled invocation is pinned to the original supervisor.
    if job.stopped {
        return finish(match (action, job.status, raw.get("result")) {
            (Action::Stop, Some(status), _) if status.terminal() => Step::Stopped { status },
            (Action::Progress, Some(Status::Success), Some(Value::Object(result)))
                if calculation_result(result) =>
            {
                Step::Completed
            }
            (Action::Progress, Some(Status::Error | Status::Cancelled), _) => {
                Fault::IsolatedCodeFailed.into()
            }
            _ => Fault::RemotePythonProtocol.into(),
        });
    }
    if job.runner != identity {
        return finish(Fault::RemotePythonUnavailable.into());
    }
    if action == Action::Progress {
        if job.status == Some(Status::Unknown) {
            return finish(Fault::IsolatedCodeFailed.into());
        }
        let seconds = if job.submitted { 17 * 60 } else { 2 * 60 };
        let expired: bool = query_scalar(
            "SELECT clock_timestamp() >= $1::text::timestamptz + make_interval(secs => $2::integer)",
        ).bind(&job.created).bind(seconds).fetch_one(&mut *db).await?;
        if expired {
            return finish(Fault::RemotePythonTimeout.into());
        }
    }
    Ok(Check::Current(Checked {
        action,
        source,
        raw,
        job,
        capability,
    }))
}

/// Reconcile a fixed idempotent invocation without running code, dispatching
/// capabilities, settling the BPMN node or integrating an output.
pub async fn reconcile(
    db: &PgPool,
    runner: &RemotePythonRunner,
    target: &Target,
) -> Result<Step, Error> {
    reconcile_inner(db, runner, target, false).await
}

pub(crate) async fn reconcile_brokered(
    db: &PgPool,
    runner: &RemotePythonRunner,
    target: &Target,
) -> Result<Step, Error> {
    reconcile_inner(db, runner, target, true).await
}

async fn reconcile_inner(
    db: &PgPool,
    runner: &RemotePythonRunner,
    target: &Target,
    broker: bool,
) -> Result<Step, Error> {
    if !remote_python::canonical_id(&target.run_id)
        || !remote_python::canonical_id(&target.occurrence_id)
    {
        return Ok(Step::Stale);
    }
    let mut snapshot = db.begin().await?;
    let checked = inspect(&mut snapshot, target, runner.identity(), broker).await?;
    snapshot.commit().await?;
    let Check::Current(checked) = checked else {
        let Check::Finish(step) = checked else {
            unreachable!()
        };
        return Ok(step);
    };
    let observed = match checked.action {
        Action::Stop => runner.cancel(&checked.job.id).await,
        Action::Progress if checked.job.submitted => runner.observe(&checked.job.id).await,
        Action::Progress => {
            runner
                .submit(
                    &checked.job.id,
                    &checked.source,
                    &checked.job.values,
                    &checked.job.handles,
                )
                .await
        }
    };
    let observed = match observed {
        Ok(observed) => observed,
        Err(fault) => return Ok(fault.into()),
    };
    if checked.action == Action::Progress
        && observed.stopped
        && observed.status == Status::Success
        && !calculation_result(&observed.result)
    {
        return Ok(Step::Unsupported);
    }

    // Both lease and immutable input must still match. A cancellation flag
    // written during the network call invalidates a successful receipt.
    let mut settle = db.begin().await?;
    let fresh = inspect(&mut settle, target, runner.identity(), broker).await?;
    let Check::Current(fresh) = fresh else {
        settle.commit().await?;
        return Ok(Step::Stale);
    };
    if fresh.action != checked.action
        || fresh.raw != checked.raw
        || fresh.source != checked.source
        || fresh.capability != checked.capability
    {
        settle.commit().await?;
        return Ok(Step::Stale);
    }
    if checked.action == Action::Progress {
        if let Some(call) = &observed.capability_call {
            let Some((alias, kind, operation)) = &checked.capability else {
                settle.commit().await?;
                return Ok(Fault::RemotePythonProtocol.into());
            };
            if !broker
                || !execution_python_broker::stage(
                    &mut settle,
                    target,
                    alias,
                    kind,
                    operation,
                    &checked.job.handles,
                    call,
                )
                .await?
            {
                settle.commit().await?;
                return Ok(Fault::RemotePythonProtocol.into());
            }
        }
    }
    let (step, stored) = on_observation(checked, observed);
    query(
        "UPDATE public.process_node_runs SET context=jsonb_set(context, '{code_jobs,activity}', $3)
         WHERE id=$1::text::uuid AND run_id=$2::text::uuid",
    )
    .bind(&target.occurrence_id)
    .bind(&target.run_id)
    .bind(stored)
    .execute(&mut *settle)
    .await?;
    settle.commit().await?;
    Ok(step)
}

fn on_observation(mut checked: Checked, observation: Observation) -> (Step, Value) {
    let (status, stopped) = (observation.status, observation.stopped);
    checked.raw["status"] = json!(status);
    checked.raw["stopped"] = json!(stopped);
    if checked.action == Action::Progress {
        checked.raw["submitted"] = json!(true);
    }
    let step = match (checked.action, stopped, status) {
        (Action::Stop, true, status) => Step::Stopped { status },
        (Action::Progress, true, Status::Success) => {
            checked.raw["result"] = Value::Object(observation.result);
            Step::Completed
        }
        (Action::Progress, true, Status::Error | Status::Cancelled)
        | (Action::Progress, false, Status::Unknown) => Fault::IsolatedCodeFailed.into(),
        (_, _, status) => Step::Waiting { status },
    };
    (step, checked.raw)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    database: Settings,
    runner: Endpoint,
    target: Target,
}

/// Private backend command. The source and values are never accepted on stdin.
pub fn run(input: &mut impl BufRead, output: &mut impl Write) -> Result<(), &'static str> {
    let Request {
        database,
        runner,
        target,
    } = serde_json::from_value(receive(input)?)
        .map_err(|_| "invalid Process Python activity request")?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| "could not start Process Python activity runtime")?;
    let result = runtime.block_on(async {
        let runner = match RemotePythonRunner::from_endpoint(runner) {
            Ok(runner) => runner,
            Err(error) => return Ok(error.into()),
        };
        let pool = database
            .write_pool(
                "galaris-process-python-activity",
                1,
                std::time::Duration::from_secs(5),
            )
            .map_err(|_| "could not open Process Python activity database")?;
        let result = reconcile(&pool, &runner, &target)
            .await
            .map_err(|_| "could not reconcile persisted Process Python activity");
        pool.close().await;
        result
    })?;
    send(output, json!(result))
}
