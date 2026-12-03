//! Durable admission and deterministic token advancement for native BPMN.

use std::{collections::BTreeSet, future::Future, pin::Pin};

use galaris_database::{Error, PgConnection, PgPool, Row, query, query_scalar};
use galaris_params::ParameterEncryption;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::execution_access::{self, Caller};
use crate::execution_plan::{self, Plan, Transition};
use crate::{
    execution_human, execution_python, execution_python_broker,
    remote_python::{self, RemotePythonRunner},
    remote_python_activity,
};

pub(crate) const PROFILE: &str = "deterministic-bpmn/v1";
const LEASE_SECONDS: i32 = 8;
const DEFAULT_REPLAY_SECONDS: i32 = 300;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Launch {
    pub agent_id: i32,
    #[serde(default)]
    input: Map<String, Value>,
    #[serde(default)]
    files: Vec<Value>,
    idempotency_key: Option<String>,
    start_event_id: Option<String>,
    actor_assignments: Option<Map<String, Value>>,
    bpmn_participant: Option<Value>,
}

pub struct Receipt {
    pub id: String,
    pub workflow: String,
    pub status: String,
    pub engine_run: Option<String>,
    pub deduplicated: bool,
}

pub enum Rejection {
    AgentScope,
    Missing,
    Archived,
    Unsupported,
    RunnerUnavailable,
    Invalid(&'static str),
    Database(Error),
}

impl From<Error> for Rejection {
    fn from(error: Error) -> Self {
        Self::Database(error)
    }
}

pub(crate) fn digest(value: &Value) -> Result<String, Error> {
    let bytes = serde_json::to_vec(value)
        .map_err(|_| Error::Protocol("invalid Process JSON frame".into()))?;
    Ok(format!("{:x}", Sha256::digest(bytes)))
}

/// A delivery owner resolves an admissible in-process route for this exact
/// launcher and fixed human. This check must not send or create an interaction.
pub type HumanDeliveryCapability =
    for<'db> fn(
        &'db mut PgConnection,
        i32,
        i32,
    ) -> Pin<Box<dyn Future<Output = Result<bool, Error>> + Send + 'db>>;

pub async fn admit(
    db: &mut PgConnection,
    caller: &Caller,
    code: &str,
    request: Launch,
    runner_identity: Option<&str>,
    requester_role_id: Option<i32>,
) -> Result<Receipt, Rejection> {
    admit_with_human_transport(
        db,
        caller,
        code,
        request,
        runner_identity,
        requester_role_id,
        None,
    )
    .await
}

/// The application opts into human admission only when the owner of the
/// private reply transport is mounted and the assigned recipient is reachable.
pub async fn admit_with_human_transport(
    db: &mut PgConnection,
    caller: &Caller,
    code: &str,
    request: Launch,
    runner_identity: Option<&str>,
    requester_role_id: Option<i32>,
    human_transport: Option<HumanDeliveryCapability>,
) -> Result<Receipt, Rejection> {
    if code.len() > 255 || request.agent_id <= 0 {
        return Err(Rejection::Invalid("Invalid Process or launcher identity"));
    }
    if !request.files.is_empty()
        || request.bpmn_participant.is_some()
        || request
            .actor_assignments
            .as_ref()
            .is_some_and(|map| !map.is_empty())
    {
        return Err(Rejection::Unsupported);
    }
    let key = request
        .idempotency_key
        .as_deref()
        .map(str::trim)
        .filter(|key| !key.is_empty());
    if key.is_some_and(|key| {
        key.chars().count() > 255
            || key.contains('\0')
            || [
                "bpmn-parallel-start:",
                "calendar-trigger:",
                "bpmn-message:",
                "bpmn-signal:",
            ]
            .iter()
            .any(|prefix| key.starts_with(prefix))
    }) {
        return Err(Rejection::Invalid("Invalid Process invocation key"));
    }
    if !execution_access::managed_agent(db, caller, request.agent_id, true).await? {
        return Err(Rejection::AgentScope);
    }
    let Some(definition) = execution_access::definition(db, code, caller).await? else {
        return Err(Rejection::Missing);
    };
    // Both keyed and content-window admissions serialize the same
    // agent/definition; ordinary workers do not hold this admission lock.
    query(
        "SELECT pg_catalog.pg_advisory_xact_lock(pg_catalog.hashtextextended(
             'galaris-process-admit:' || $1::integer::text || ':' || $2::integer::text, 0))",
    )
    .bind(request.agent_id)
    .bind(definition.id)
    .execute(&mut *db)
    .await?;
    if let Some(key) = key
        && let Some(row) = query(
            "SELECT id::text,status,engine_run_id,launch_snapshot->>'start_event_id' AS start_key,
                    engine_metadata#>>'{native,execution_profile}' AS profile
             FROM public.process_runs WHERE process_id=$1 AND launcher_agent_id=$2 AND idempotency_key=$3
               AND deleted_at IS NULL AND engine_code='galaris'",
        ).bind(definition.id).bind(request.agent_id).bind(key).fetch_optional(&mut *db).await?
    {
        if row.try_get::<Option<&str>, _>("profile")? != Some(PROFILE) {
            return Err(Rejection::Unsupported);
        }
        let prior_start: Option<&str> = row.try_get("start_key")?;
        if request.start_event_id.as_deref().is_some_and(|requested| Some(requested) != prior_start) {
            return Err(Rejection::Invalid("This invocation uses a different Start Event"));
        }
        return Ok(Receipt {
            id: row.try_get("id")?,
            status: row.try_get("status")?,
            engine_run: row.try_get("engine_run_id")?,
            workflow: definition.workflow,
            deduplicated: true,
        });
    }
    if definition.archived {
        return Err(Rejection::Archived);
    }
    let Some((plan, graph)) = Plan::compile(&definition.xml) else {
        return Err(Rejection::Unsupported);
    };
    if plan.uses_python && runner_identity.is_none() {
        return Err(Rejection::RunnerUnavailable);
    }
    for user in plan.human_assignees().collect::<BTreeSet<_>>() {
        let Some(transport) = human_transport else {
            return Err(Rejection::Unsupported);
        };
        if !execution_human::active_recipient(db, user).await?
            || !transport(db, request.agent_id, user).await?
        {
            return Err(Rejection::Invalid(
                "No active private conversation with the assigned human",
            ));
        }
    }
    if request
        .start_event_id
        .as_ref()
        .is_some_and(|key| key != &plan.start)
    {
        return Err(Rejection::Invalid("Unknown Start Event for this Process"));
    }
    let data = plan.input(&request.input).map_err(Rejection::Invalid)?;
    let mut fingerprint_input = json!({"process_id":definition.id,"input":data,"files":[]});
    if let Some(start) = &request.start_event_id {
        fingerprint_input["start_event_id"] = json!(start);
    }
    let fingerprint = digest(&fingerprint_input)?;
    if key.is_none() {
        let window: Option<Option<String>> = query_scalar(
            "SELECT value FROM public.params WHERE name='PROCESS_IDEMPOTENCY_WINDOW_SECONDS'",
        )
        .fetch_optional(&mut *db)
        .await?;
        let seconds = window
            .flatten()
            .and_then(|value| value.parse::<i32>().ok())
            .unwrap_or(DEFAULT_REPLAY_SECONDS)
            .max(0);
        if seconds > 0
            && let Some(row) = query(
                "SELECT id::text,status,engine_run_id FROM public.process_runs
                 WHERE process_id=$1 AND launcher_agent_id=$2 AND content_fingerprint=$3 AND deleted_at IS NULL
                   AND engine_code='galaris' AND engine_metadata#>>'{native,execution_profile}'=$4
                   AND created_at>=clock_timestamp()-make_interval(secs=>$5::integer)
                 ORDER BY created_at DESC LIMIT 1",
            ).bind(definition.id).bind(request.agent_id).bind(&fingerprint).bind(PROFILE).bind(seconds)
                .fetch_optional(&mut *db).await?
        {
            return Ok(Receipt {
                id: row.try_get("id")?, status: row.try_get("status")?, engine_run: row.try_get("engine_run_id")?,
                workflow: definition.workflow, deduplicated: true,
            });
        }
    }
    let mut snapshot = json!({
        "version":1,"workflow_id":definition.workflow,"process_label":definition.title,
        "service_code":"galaris","input":data,"files":[],"participant_agents":[request.agent_id],
        "definition":{"xml":definition.xml,"graph":graph,"revision":definition.revision},
    });
    if let Some(start) = &request.start_event_id {
        snapshot["start_event_id"] = json!(start);
    }
    if plan.uses_python {
        snapshot["isolated_python_runner"] = json!(runner_identity);
        snapshot["isolated_python_role_id"] = json!(requester_role_id);
    }
    // The durable entry is resolved even if the client omitted it. Preserve
    // whether it was explicitly requested for identical-key replay checks.
    if let Some(start) = &request.start_event_id {
        snapshot["requested_start_event_id"] = json!(start);
    }
    let id: String = query_scalar(
        "INSERT INTO public.process_runs (id,process_id,launcher_agent_id,requester_user_id,
             engine_code,correlation_id,callback_token,launch_snapshot,status,input,
             idempotency_key,content_fingerprint,engine_metadata,created_by,updated_by)
         VALUES (gen_random_uuid(),$1,$2,$3,'galaris','proc-'||replace(gen_random_uuid()::text,'-',''),
             replace(gen_random_uuid()::text||gen_random_uuid()::text,'-',''),$4,'queued',$5,$6,$7,$8,$3,$3)
         RETURNING id::text",
    ).bind(definition.id).bind(request.agent_id).bind(caller.user).bind(snapshot)
        .bind(Value::Object(data.clone())).bind(key).bind(fingerprint)
        .bind(json!({"native":{"execution_profile":PROFILE,"initialized":false,"status":"queued"}}))
        .fetch_one(&mut *db).await?;
    query("INSERT INTO public.process_start_jobs (run_id) VALUES ($1::text::uuid)")
        .bind(&id)
        .execute(&mut *db)
        .await?;
    let mut created = json!({"workflow_id":definition.workflow});
    if let Some(start) = &request.start_event_id {
        created["start_event_id"] = json!(start);
    }
    event(db, &id, "run:created", "galaris", "run.created", created).await?;
    event(
        db,
        &id,
        "engine:start:requested",
        "galaris",
        "engine.start.requested",
        json!({"service_code":"galaris"}),
    )
    .await?;
    let mut origins = Map::new();
    let recorded: String = query_scalar(
        "SELECT to_char(clock_timestamp() AT TIME ZONE 'UTC',
        'YYYY-MM-DD\"T\"HH24:MI:SS.US\"+00:00\"')",
    )
    .fetch_one(&mut *db)
    .await?;
    for name in plan.selected_inputs() {
        if let Some(value) = data.get(name) {
            let origin = if request.input.contains_key(name) {
                json!({"kind":"human","actor_user_id":caller.user})
            } else {
                json!({"kind":"default","definition_revision":definition.revision})
            };
            origins.insert(
                name.clone(),
                json!({
                    "kind":origin["kind"],"value_sha256":digest(value)?,"recorded_at":recorded,
                }),
            );
            let entry = origins.get_mut(name).expect("recorded origin");
            for key in ["actor_user_id", "definition_revision"] {
                if let Some(value) = origin.get(key) {
                    entry[key] = value.clone();
                }
            }
        }
    }
    if !origins.is_empty() {
        query("UPDATE public.process_runs SET input_provenance=$2 WHERE id=$1::text::uuid")
            .bind(&id)
            .bind(Value::Object(origins.clone()))
            .execute(&mut *db)
            .await?;
        event(
            db,
            &id,
            "run:inputs:origins",
            "native",
            "run.inputs.provenance",
            json!({"changes":origins}),
        )
        .await?;
    }
    Ok(Receipt {
        id,
        status: "queued".into(),
        workflow: definition.workflow,
        engine_run: None,
        deduplicated: false,
    })
}

pub(crate) async fn event(
    db: &mut PgConnection,
    run: &str,
    key: &str,
    source: &str,
    kind: &str,
    payload: Value,
) -> Result<(), Error> {
    query(
        "INSERT INTO public.process_run_events (run_id,event_id,source,event_type,payload)
            VALUES ($1::text::uuid,$2,$3,$4,$5)",
    )
    .bind(run)
    .bind(key)
    .bind(source)
    .bind(kind)
    .bind(payload)
    .execute(db)
    .await?;
    Ok(())
}

struct Claim {
    run: String,
    lease: String,
}

async fn claim(pool: &PgPool) -> Result<Option<Claim>, Error> {
    let mut tx = pool.begin().await?;
    let run: Option<String> = query_scalar(
        "SELECT r.id::text FROM public.process_runs r
         LEFT JOIN public.process_start_jobs j ON j.run_id=r.id
         WHERE r.engine_code='galaris' AND r.deleted_at IS NULL
           AND r.engine_metadata#>>'{native,execution_profile}'=$1
           AND (r.status='cancelling' OR
                 ((r.status='running' OR (r.status='queued' AND j.status='pending' AND j.available_at<=clock_timestamp()))
                   AND (r.engine_metadata#>'{native,cancel_requested}') IS DISTINCT FROM 'true'::jsonb
                   AND (r.engine_metadata#>'{native,paused}') IS DISTINCT FROM 'true'::jsonb))
           AND (r.status<>'running' OR NOT EXISTS (
                 SELECT 1 FROM public.process_node_runs n
                 JOIN public.process_node_attempts a ON a.node_run_id=n.id
                 WHERE n.run_id=r.id AND n.status='waiting'
                   AND n.context#>>'{native_human,contract}'='binary_decision'
                   AND a.status='human_waiting'))
           AND (CASE WHEN pg_input_is_valid(r.engine_metadata#>>'{native,next_step_at}','timestamptz')
                  THEN (r.engine_metadata#>>'{native,next_step_at}')::timestamptz<=clock_timestamp()
                  ELSE true END)
           AND (CASE WHEN pg_input_is_valid(r.engine_metadata#>>'{native,lease_until}','timestamptz')
                  THEN (r.engine_metadata#>>'{native,lease_until}')::timestamptz<=clock_timestamp()
                  ELSE true END)
         ORDER BY r.created_at,r.id LIMIT 1 FOR UPDATE OF r SKIP LOCKED",
    ).bind(PROFILE).fetch_optional(&mut *tx).await?;
    let Some(run) = run else {
        tx.commit().await?;
        return Ok(None);
    };
    let lease: String = query_scalar(
        "WITH claim AS (SELECT replace(gen_random_uuid()::text,'-','') AS lease,
             to_char((clock_timestamp()+make_interval(secs=>$2::integer)) AT TIME ZONE 'UTC',
               'YYYY-MM-DD\"T\"HH24:MI:SS.US\"+00:00\"') AS deadline)
         UPDATE public.process_runs r SET engine_metadata=jsonb_set(r.engine_metadata,'{native}',
             (r.engine_metadata->'native')||jsonb_build_object('lease',claim.lease,'lease_until',claim.deadline))
         FROM claim WHERE r.id=$1::text::uuid RETURNING claim.lease",
    ).bind(&run).bind(LEASE_SECONDS).fetch_one(&mut *tx).await?;
    query("UPDATE public.process_start_jobs j SET attempts=j.attempts+1,locked_at=clock_timestamp()
           FROM public.process_runs r WHERE j.run_id=r.id AND r.id=$1::text::uuid AND r.status='queued'")
        .bind(&run).execute(&mut *tx).await?;
    // Commit the fence separately. A stopped worker may leave this lease;
    // another worker can settle the same token after the lease expires.
    tx.commit().await?;
    Ok(Some(Claim { run, lease }))
}

/// One bounded durable transition; no outbound effect, disk or Python.
pub async fn step(pool: &PgPool) -> Result<bool, Error> {
    step_with_runner(pool, None).await
}

/// Reuse the Process-owned runner receipt operation after releasing the DB
/// connection. This worker never executes Python inside the backend.
pub async fn step_with_runner(
    pool: &PgPool,
    runner: Option<&RemotePythonRunner>,
) -> Result<bool, Error> {
    step_internal(pool, runner, None, false).await
}

/// This composition opts into the supported Services broker. The public
/// reconciliation-only operation cannot dispatch Service effects.
pub async fn step_with_capabilities(
    pool: &PgPool,
    runner: Option<&RemotePythonRunner>,
    encryption: Option<&ParameterEncryption>,
) -> Result<bool, Error> {
    step_internal(pool, runner, encryption, true).await
}

async fn step_internal(
    pool: &PgPool,
    runner: Option<&RemotePythonRunner>,
    encryption: Option<&ParameterEncryption>,
    broker: bool,
) -> Result<bool, Error> {
    let Some(claim) = claim(pool).await? else {
        return Ok(false);
    };
    if let Some(target) = execution_python::pending(pool, &claim.run, &claim.lease).await? {
        let receipt = match runner {
            Some(runner) if broker => {
                if execution_python_broker::advance(pool, &target, runner, encryption).await? {
                    return Ok(true);
                }
                remote_python_activity::reconcile_brokered(pool, runner, &target).await?
            }
            Some(runner) => remote_python_activity::reconcile(pool, runner, &target).await?,
            None => remote_python::Fault::RemotePythonUnavailable.into(),
        };
        let mut tx = pool.begin().await?;
        if !broker || !execution_python_broker::protect_result(&mut tx, &target, encryption).await?
        {
            execution_python::apply(&mut tx, &target, receipt).await?;
        }
        tx.commit().await?;
        return Ok(true);
    }
    let mut tx = pool.begin().await?;
    settle(&mut tx, &claim).await?;
    tx.commit().await?;
    Ok(true)
}

async fn settle(db: &mut PgConnection, claim: &Claim) -> Result<(), Error> {
    let row = query(
        "SELECT status,launch_snapshot#>'{definition,graph}' AS graph,
                launch_snapshot->>'isolated_python_runner' AS python_runner,input,data,engine_metadata
         FROM public.process_runs WHERE id=$1::text::uuid AND deleted_at IS NULL AND engine_code='galaris'
           AND status IN ('queued','running') AND engine_metadata#>>'{native,execution_profile}'=$3
           AND engine_metadata#>>'{native,lease}'=$2
           AND (engine_metadata#>>'{native,lease_until}')::timestamptz>clock_timestamp()
           AND (engine_metadata#>'{native,cancel_requested}') IS DISTINCT FROM 'true'::jsonb
           AND (engine_metadata#>'{native,paused}') IS DISTINCT FROM 'true'::jsonb
         FOR UPDATE",
    ).bind(&claim.run).bind(&claim.lease).bind(PROFILE).fetch_optional(&mut *db).await?;
    let Some(row) = row else { return Ok(()) };
    let frozen: Option<Value> = row.try_get("graph")?;
    let Some(plan) = frozen.as_ref().and_then(Plan::from_frozen) else {
        return fail(db, &claim.run, "invalid_launch_snapshot").await;
    };
    let status: &str = row.try_get("status")?;
    let mut engine: Value = row.try_get("engine_metadata")?;
    if status == "queued" {
        let input: Value = row.try_get("input")?;
        let Some(data) = input.as_object() else {
            return fail(db, &claim.run, "invalid_launch_snapshot").await;
        };
        enqueue(db, &claim.run, &plan.start, 1, None).await?;
        for (name, value) in data {
            query(
                "INSERT INTO public.process_variable_changes (run_id,name,origin,value)
                   VALUES ($1::text::uuid,$2,'initial',$3)",
            )
            .bind(&claim.run)
            .bind(name)
            .bind(value)
            .execute(&mut *db)
            .await?;
        }
        query(
            "UPDATE public.process_start_jobs SET status='done',locked_at=NULL
               WHERE run_id=$1::text::uuid AND status='pending'",
        )
        .bind(&claim.run)
        .execute(&mut *db)
        .await?;
        engine["native"] = json!({"execution_profile":PROFILE,"status":"running","initialized":true,
            "paused":false,"breakpoints":[],"sequence":1,"frontier_sequence":1});
        query("UPDATE public.process_runs SET status='running',engine_run_id=id::text,started_at=clock_timestamp(),
               data=input,execution_state=execution_state||'{\"data_initialized\":true,\"data_writers\":{}}',
               engine_metadata=$2 WHERE id=$1::text::uuid")
            .bind(&claim.run).bind(engine).execute(&mut *db).await?;
        return event(
            db,
            &claim.run,
            "engine:start:accepted",
            "galaris",
            "engine.start.accepted",
            json!({"from":"queued","to":"running","accepted":true,"engine_run_id":claim.run}),
        )
        .await;
    }
    let ready = query(
        "SELECT id::text,node_key,admission_order,context,status FROM public.process_node_runs
         WHERE run_id=$1::text::uuid AND (status='ready' OR
              (status='waiting' AND context#>>'{native_human,contract}'='binary_decision'))
         ORDER BY admission_order,id LIMIT 2 FOR UPDATE",
    )
    .bind(&claim.run)
    .fetch_all(&mut *db)
    .await?;
    let [node] = ready.as_slice() else {
        return fail(db, &claim.run, "invalid_native_frontier").await;
    };
    let identity: &str = node.try_get("id")?;
    let key: &str = node.try_get("node_key")?;
    let order: i64 = node.try_get("admission_order")?;
    let mut context: Value = node.try_get("context")?;
    let data: Value = row.try_get("data")?;
    let waiting = node.try_get::<&str, _>("status")? == "waiting";
    let transition = if waiting {
        execution_human::accepted_decision(db, identity)
            .await?
            .and_then(|decision| plan.human_continuation(key, decision))
    } else {
        plan.transition(key, &data)
    };
    let Some(transition) = transition else {
        return fail(db, &claim.run, "invalid_native_frontier").await;
    };
    let mut output = None;
    let mut receipt = json!({"node":key,"occurrence":identity});
    match transition {
        Transition::Follow {
            target,
            flow,
            decision,
        } => {
            enqueue(db, &claim.run, target, order + 1, Some((identity, flow))).await?;
            if let Some(decision) = decision {
                if waiting && let Some(fields) = context.as_object_mut() {
                    fields.remove("human_waiting");
                }
                let choice = execution_plan::branch_receipt(flow, decision);
                context["branch_receipt"] = choice.clone();
                receipt["branch"] = choice;
            }
            engine["native"]["frontier_sequence"] = json!(order + 1);
        }
        Transition::Python => {
            let Some(inputs) = plan.python_inputs(key, &data) else {
                return fail(db, &claim.run, "invalid_activity_input").await;
            };
            let Some(runner): Option<String> = row.try_get("python_runner")? else {
                return fail(db, &claim.run, "invalid_launch_snapshot").await;
            };
            execution_python::stage(
                db,
                identity,
                &runner,
                inputs,
                &data,
                plan.python_capability_alias(key),
            )
            .await?;
            return execution_python::release(db, &claim.run).await;
        }
        Transition::HumanDecision => {
            let Some(decision) = plan.human_decision(key, &data) else {
                return fail(db, &claim.run, "invalid_human_question").await;
            };
            if !execution_human::active_recipient(db, decision.assigned_user_id).await? {
                return fail(db, &claim.run, "inactive_human_actor").await;
            }
            execution_human::stage(db, identity, decision).await?;
            return execution_python::release(db, &claim.run).await;
        }
        Transition::Finish { values, names } => {
            let values = Value::Object(values);
            engine["native"]["status"] = json!("success");
            engine["native"]["output"] = values.clone();
            engine["native"]["end_output_names"] = json!(names);
            engine["native"]["end_results"] = json!({(identity): values});
            output = Some(values);
        }
    }
    query(
        "UPDATE public.process_node_runs SET status='success',started_at=COALESCE(started_at,clock_timestamp()),
            finished_at=clock_timestamp(),output=$2,context=$3 WHERE id=$1::text::uuid",
    )
    .bind(identity)
    .bind(&output)
    .bind(context)
    .execute(&mut *db)
    .await?;
    event(
        db,
        &claim.run,
        &format!("node:{identity}:success"),
        "native",
        "node.completed",
        receipt,
    )
    .await?;
    let state = engine["native"]
        .as_object_mut()
        .expect("claimed native Process state");
    state.remove("lease");
    state.remove("lease_until");
    let sequence = state
        .get("sequence")
        .and_then(Value::as_i64)
        .unwrap_or_default();
    state.insert("sequence".into(), json!(sequence + 1));
    if let Some(output) = output {
        query("UPDATE public.process_runs SET status='success',output=$2,finished_at=clock_timestamp(),
               engine_metadata=$3 WHERE id=$1::text::uuid")
            .bind(&claim.run).bind(output).bind(engine).execute(&mut *db).await?;
        event(
            db,
            &claim.run,
            "engine:snapshot:success",
            "galaris",
            "engine.snapshot",
            json!({"from":"running","to":"success","accepted":true}),
        )
        .await?;
    } else {
        query("UPDATE public.process_runs SET engine_metadata=$2 WHERE id=$1::text::uuid")
            .bind(&claim.run)
            .bind(engine)
            .execute(&mut *db)
            .await?;
    }
    Ok(())
}

pub(crate) async fn enqueue(
    db: &mut PgConnection,
    run: &str,
    node: &str,
    order: i64,
    previous: Option<(&str, &str)>,
) -> Result<(), Error> {
    let context = match previous {
        Some((node, flow)) => {
            json!({"body_path":[],"token_predecessors":[node],"incoming_flow":flow})
        }
        None => json!({"body_path":[],"token_predecessors":[]}),
    };
    query("WITH next AS (SELECT gen_random_uuid() AS id)
           INSERT INTO public.process_node_runs (id,run_id,node_key,occurrence,admission_order,status,context)
           SELECT id,$1::text::uuid,$2,id::text,$3,'ready',$4 FROM next")
        .bind(run).bind(node).bind(order).bind(context).execute(db).await?;
    Ok(())
}

pub async fn cancel(db: &mut PgConnection, caller: &Caller, id: &str) -> Result<String, Rejection> {
    query("SELECT pg_catalog.pg_advisory_xact_lock_shared(1195656264,0)")
        .execute(&mut *db)
        .await?;
    let Some(run) = query(
        "SELECT status,process_id FROM public.process_runs WHERE id=$1::text::uuid AND deleted_at IS NULL
            AND engine_code='galaris' AND engine_metadata#>>'{native,execution_profile}'=$2 FOR UPDATE",
    ).bind(id).bind(PROFILE).fetch_optional(&mut *db).await? else {
        return Err(Rejection::Missing);
    };
    if !execution_access::allowed(db, run.try_get("process_id")?, caller, None, true).await? {
        return Err(Rejection::AgentScope);
    }
    let status: String = run.try_get("status")?;
    if matches!(
        status.as_str(),
        "cancelled" | "success" | "error" | "cancelling"
    ) {
        return Ok(status);
    }
    let has_effect: bool = query_scalar(
        "SELECT EXISTS(SELECT 1 FROM public.process_node_runs WHERE run_id=$1::text::uuid
             AND status='waiting' AND context#>'{code_jobs,activity}' IS NOT NULL)",
    )
    .bind(id)
    .fetch_one(&mut *db)
    .await?;
    if has_effect {
        execution_python::start_stop(db, id, None).await?;
        Ok("cancelling".into())
    } else {
        // No durable effect intention exists. The transaction holding the
        // run lock prevents a worker from creating one after this receipt.
        execution_human::stop_waits(db, id, None).await?;
        execution_python::finish_stop(db, id, None).await?;
        Ok("cancelled".into())
    }
}

async fn fail(db: &mut PgConnection, run: &str, code: &str) -> Result<(), Error> {
    execution_human::stop_waits(db, run, Some(code)).await?;
    query(
        "UPDATE public.process_runs SET status='error',output=NULL,finished_at=clock_timestamp(),
             error_code=$2,error_message='The durable BPMN marking is invalid',
             engine_metadata=jsonb_set(engine_metadata,'{native}',
                 ((engine_metadata->'native')-'lease'-'lease_until')||'{\"status\":\"error\"}')
           WHERE id=$1::text::uuid",
    )
    .bind(run)
    .bind(code)
    .execute(&mut *db)
    .await?;
    query(
        "UPDATE public.process_start_jobs SET status='failed',locked_at=NULL
           WHERE run_id=$1::text::uuid AND status='pending'",
    )
    .bind(run)
    .execute(&mut *db)
    .await?;
    query(
        "UPDATE public.process_node_runs SET status='error',finished_at=clock_timestamp()
           WHERE run_id=$1::text::uuid AND (status='ready' OR
               (status='waiting' AND context#>>'{native_human,contract}'='binary_decision'))",
    )
    .bind(run)
    .execute(&mut *db)
    .await?;
    event(
        db,
        run,
        "engine:snapshot:error",
        "galaris",
        "engine.snapshot",
        json!({"to":"error","accepted":true,"code":code}),
    )
    .await
}
