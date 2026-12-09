//! Native launch of explicitly selected, unstarted text-only WorkItems.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{FromRow, PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::{
    app::{
        agent::{
            contracts::{InferenceError, InferenceRequest, ModelParameters, Output},
            decision::DecisionQuestions,
            policy::{
                DispatchChoice, DispatchChoices, DispatchDecision, DispatchSelection, DriverPolicy,
                Effort, Language, Organization, Route, WorkConstraints, work_dispatch,
            },
        },
        llm::store::InferenceStore,
    },
    core::{authorize, params::crypto::Encryption},
};

use super::{
    execution,
    inference::{WorkClaim, WorkDriver, WorkStep},
    native_budget, native_control,
    native_plan::reserve::{PlanningLease, reserve_planning_in},
};

pub(super) mod catalog;
pub(crate) mod chat_admission;
mod decision;
pub(super) mod retry;
mod runtime;
pub(crate) use runtime::serve;
pub(super) use runtime::{execution_result, failure_message};

const NATIVE_OWNER: &str = "rust-task-text";
pub(super) const WORKER: &str = NATIVE_OWNER;
pub(super) const LEASE_SECONDS: i32 = 45;
const AGENT_SLOT_NAMESPACE: i32 = 0x47414C;
const USER_SLOT_NAMESPACE: i32 = 0x55534552;

type Tx<'a> = Transaction<'a, Postgres>;

#[derive(Debug)]
pub(crate) enum LaunchError {
    InvalidInput,
    Forbidden,
    NotFound,
    Conflict,
    Unsupported,
    Inference(InferenceError),
    Storage(sqlx::Error),
}

impl From<sqlx::Error> for LaunchError {
    fn from(error: sqlx::Error) -> Self {
        Self::Storage(error)
    }
}

impl From<InferenceError> for LaunchError {
    fn from(error: InferenceError) -> Self {
        Self::Inference(error)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct NativeRun {
    inference_id: Uuid,
    claim: WorkClaim,
    base_cost: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    dispatch: Option<NativeDispatch>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct NativeDispatch {
    choices: Vec<DispatchChoice>,
    language: Language,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    decision_questions: Option<DecisionQuestions>,
    executor: InferenceRequest,
    executor_claim: WorkClaim,
    executor_id: Uuid,
}

#[derive(FromRow)]
struct WorkDraft {
    agent_id: i32,
    owner_id: i32,
    requester: Option<i32>,
    status: String,
    objective: Option<String>,
    objective_media_type: String,
    forced_route: Option<String>,
    forced_effort: Option<String>,
    reasoning_effort_override: Option<String>,
    data: Option<Value>,
    cost: f64,
    unstarted: bool,
    text_only: bool,
    owned_native: bool,
}

/// Claim and freeze a new, directly authored text Work under its normal identity.
/// A pre-existing Work attempt is owned by its scheduler and cannot be adopted.
pub(crate) async fn launch(
    pool: &PgPool,
    work_id: Uuid,
    actor_id: i32,
    role_id: Option<i32>,
    encryption: Option<&Encryption>,
) -> Result<Uuid, LaunchError> {
    let mut tx = pool.begin().await?;
    if !authorize::lock_any(&mut tx, actor_id, role_id, &["WORK_EDIT"]).await? {
        return Err(LaunchError::Forbidden);
    }
    let manage_all = authorize::lock_any(&mut tx, actor_id, role_id, &["AGENT_MANAGE_ALL"]).await?;
    let id = launch_draft_in(
        pool, &mut tx, work_id, actor_id, manage_all, None, encryption,
    )
    .await?;
    tx.commit().await?;
    Ok(id)
}

pub(super) async fn launch_draft_in(
    pool: &PgPool,
    mut tx: &mut Tx<'_>,
    work_id: Uuid,
    actor_id: i32,
    manage_all: bool,
    scheduled: Option<ScheduledSource>,
    encryption: Option<&Encryption>,
) -> Result<Uuid, LaunchError> {
    let draft = read_draft(&mut tx, work_id, actor_id, manage_all, scheduled).await?;
    if draft.status == "DISPATCH"
        && draft.owned_native
        && let Some(inference) = native_control::release_dispatch(tx, work_id, actor_id).await?
    {
        return Ok(inference);
    }
    let forced_plan = is_explicit_plan(
        draft.forced_route.as_deref(),
        draft.forced_effort.as_deref(),
    );
    if forced_plan
        && draft.owned_native
        && draft.status == "PLAN"
        && let Some(inference_id) = previous_explicit_plan(&mut tx, work_id).await?
    {
        return Ok(inference_id);
    }
    if matches!(
        draft.status.as_str(),
        "CREATE" | "EXEC" | "SUCCESS" | "ERROR"
    ) && let Some(run) = previous_launch(&mut tx, work_id).await?
    {
        return Ok(run.inference_id);
    }
    if draft.status != "CREATE" || !draft.unstarted {
        return Err(LaunchError::Conflict);
    }
    let mut data = draft.data.unwrap_or_else(|| json!({}));
    match scheduled {
        Some(ScheduledSource::Calendar(trigger)) => {
            if data.get("calendar_trigger_id") != Some(&json!(trigger)) {
                return Err(LaunchError::Conflict);
            }
            data.as_object_mut()
                .ok_or(LaunchError::InvalidInput)?
                .remove("calendar_trigger_id");
        }
        Some(ScheduledSource::Goal { goal, cycle }) => {
            if data.get("native_goal_admission")
                != Some(&super::scheduled_admission::goal_receipt(goal, cycle))
                || data.get("goal_cycle_id") != Some(&json!(cycle))
                || data["retention_reasons"] != json!(["goal_judgement"])
            {
                return Err(LaunchError::Conflict);
            }
            // These service-owned fields are used as evidence above, not as instructions.
            let validated = data.as_object_mut().ok_or(LaunchError::InvalidInput)?;
            for key in [
                "native_goal_admission",
                "goal_cycle_id",
                "retention_reasons",
            ] {
                validated.remove(key);
            }
        }
        None => {}
    }
    if !draft.text_only || !draft.cost.is_finite() || draft.cost < 0.0 || !text_metadata(&data) {
        return Err(LaunchError::Unsupported);
    }
    if data["pause_reasons"] == json!(["user"]) {
        // The draft is locked and still unstarted. Clearing the hold and claiming
        // its first attempt are atomic, including when admission is refused.
        sqlx::query("UPDATE public.work SET paused=false,data=data-'pause_reasons' WHERE id=$1")
            .bind(work_id)
            .execute(&mut **tx)
            .await?;
        data.as_object_mut()
            .expect("validated Work metadata")
            .remove("pause_reasons");
    }
    let objective = plain_objective(
        draft.objective.as_deref().unwrap_or_default(),
        &draft.objective_media_type,
    )
    .ok_or(LaunchError::Unsupported)?;
    let requester = draft.requester.ok_or(LaunchError::Unsupported)?;
    let active_requester = sqlx::query_scalar::<_, i32>(
        "SELECT id FROM public.users WHERE id=$1 AND is_active FOR SHARE",
    )
    .bind(requester)
    .fetch_optional(&mut **tx)
    .await?;
    if active_requester.is_none() {
        return Err(LaunchError::Unsupported);
    }
    let language = data["language"].as_str().unwrap_or("en");
    let automatic = draft.forced_route.is_none() && draft.forced_effort.is_none();
    let forced_exec = explicit_exec_effort(
        draft.forced_route.as_deref(),
        draft.forced_effort.as_deref(),
    );
    if (automatic || forced_plan) && !draft.owned_native {
        return Err(LaunchError::Unsupported);
    }
    let target = catalog::resolve_execution(
        &mut tx,
        draft.agent_id,
        requester,
        forced_exec.unwrap_or(Effort::Standard),
        draft
            .reasoning_effort_override
            .as_deref()
            .filter(|_| !forced_plan),
        encryption,
    )
    .await?;
    check_capacity(
        &mut tx,
        work_id,
        draft.agent_id,
        draft.owner_id,
        target.parallel_work_items,
    )
    .await?;

    let policy = DriverPolicy::for_driver(Some(target.driver.code()))
        .map_err(|_| LaunchError::Unsupported)?;
    let selection = work_dispatch(
        policy,
        WorkConstraints {
            forced_route: draft.forced_route.as_deref(),
            forced_effort: draft.forced_effort.as_deref(),
            current_message: &objective,
            language,
            ..WorkConstraints::default()
        },
    )
    .map_err(|_| LaunchError::Unsupported)?;
    let (language, decision, choices) = match selection {
        DispatchSelection::Deterministic { decision, .. } if !automatic => {
            (decision.language, Some(decision), None)
        }
        DispatchSelection::Infer(choices) if automatic && target.driver == WorkDriver::Internal => {
            let language = match language.trim().to_ascii_lowercase().as_str() {
                "fr" => Language::Fr,
                "zh" => Language::Zh,
                _ => Language::En,
            };
            (language, None, Some(choices))
        }
        _ => return Err(LaunchError::Unsupported),
    };
    let language_name = match language {
        Language::En => "en",
        Language::Fr => "fr",
        Language::Zh => "zh",
    };
    let store = InferenceStore::new(pool.clone());
    if forced_plan {
        let decision = decision
            .filter(|decision| {
                target.driver == WorkDriver::Internal
                    && decision.choice.route == Route::Plan
                    && decision.choice.effort == Effort::High
                    && decision.organization == Organization::Direct
                    && decision.clarification_questions.is_empty()
            })
            .ok_or(LaunchError::Unsupported)?;
        let inference_id = launch_explicit_plan_in(
            &mut tx,
            &store,
            work_id,
            actor_id,
            deterministic_dispatch(&decision, target.driver, policy),
            encryption,
        )
        .await?;
        return Ok(inference_id);
    }
    let lease = Uuid::new_v4();
    let (run, request) = text_turn(
        &target,
        work_id,
        draft.agent_id,
        draft.cost,
        objective,
        language_name,
    );
    if let Some(choices) = choices {
        let inference_id = reserve_dispatch_in(
            &store,
            &mut tx,
            run,
            request,
            DispatchStart {
                choices,
                language,
                requester,
                actor_id,
                reasoning_override: draft.reasoning_effort_override,
                chat_link: None,
                encryption,
            },
        )
        .await?;
        return Ok(inference_id);
    }
    let requested = forced_exec.ok_or(LaunchError::Unsupported)?;
    let decision = decision
        .filter(|decision| {
            decision.choice.route == Route::Exec
                && decision.choice.effort == requested
                && decision.organization == Organization::Direct
                && decision.clarification_questions.is_empty()
        })
        .ok_or(LaunchError::Unsupported)?;
    persist_claim(
        &mut tx,
        &run,
        lease,
        actor_id,
        ExplicitStart {
            effort: requested,
            chat_link: None,
        },
        &deterministic_dispatch(&decision, target.driver, policy),
    )
    .await?;
    match target.driver {
        WorkDriver::Internal => {
            execution::submit_in(
                &store,
                &mut tx,
                run.inference_id,
                &request,
                &run.claim,
                lease,
            )
            .await?
        }
        WorkDriver::ClaudeEmbedded => {
            execution::reserve_operation(
                &store,
                &mut tx,
                run.inference_id,
                &request,
                &run.claim,
                lease,
            )
            .await?
        }
    };
    Ok(run.inference_id)
}

#[derive(Clone, Copy)]
pub(super) enum ScheduledSource {
    Calendar(Uuid),
    Goal { goal: Uuid, cycle: Uuid },
}

struct DispatchStart<'a> {
    choices: DispatchChoices,
    language: Language,
    requester: i32,
    actor_id: i32,
    reasoning_override: Option<String>,
    chat_link: Option<ChatLink>,
    encryption: Option<&'a Encryption>,
}

async fn reserve_dispatch_in(
    store: &InferenceStore,
    tx: &mut Tx<'_>,
    executor_run: NativeRun,
    executor: InferenceRequest,
    start: DispatchStart<'_>,
) -> Result<Uuid, LaunchError> {
    let model = catalog::resolve_dispatch(
        tx,
        executor_run.claim.agent_id,
        start.requester,
        start.encryption,
    )
    .await?;
    let mut claim = executor_run.claim.clone();
    claim.attempt_id = Uuid::new_v4();
    claim.run_id = Uuid::new_v4();
    claim.model_id = model.model_id;
    claim.model_code = model.model_code;
    claim.reasoning_effort = start.reasoning_override.or(model.reasoning_effort);
    claim.executor_profile_effort = None;
    claim.request_limit = Some(3);
    let language = match start.language {
        Language::En => "en",
        Language::Fr => "fr",
        Language::Zh => "zh",
    };
    let decision_questions = model
        .decision
        .as_ref()
        .map(|_| decision::questions(start.choices.choices()))
        .transpose()?;
    let output = match &decision_questions {
        Some(questions) => Output::Decision {
            questions: questions.clone(),
        },
        None => start.choices.output()?,
    };
    let request = InferenceRequest {
        origin: claim.origin(),
        run_id: claim.run_id,
        llm_id: claim.model_id,
        prompt: executor.prompt.clone(),
        system_prompt: dispatch_prompt(&start.choices, language),
        history: Vec::new(),
        parameters: ModelParameters {
            temperature: Some(0.0),
            max_output_tokens: Some(256),
            additional: claim
                .reasoning_effort
                .iter()
                .map(|effort| ("reasoning_effort".into(), json!(effort)))
                .collect(),
            ..ModelParameters::default()
        },
        output,
        purpose: "agent.dispatch".into(),
        deadline_seconds: executor.deadline_seconds,
    };
    let run = NativeRun {
        inference_id: Uuid::new_v4(),
        claim,
        base_cost: executor_run.base_cost,
        dispatch: Some(NativeDispatch {
            choices: start.choices.choices().to_vec(),
            language: start.language,
            decision_questions,
            executor,
            executor_claim: executor_run.claim,
            executor_id: executor_run.inference_id,
        }),
    };
    let lease = Uuid::new_v4();
    persist_dispatch_attempt(tx, &run, lease, start.actor_id, start.chat_link).await?;
    execution::submit_dispatch_in(
        store,
        tx,
        run.inference_id,
        &request,
        &run.claim,
        lease,
        model.decision.as_ref(),
    )
    .await?;
    Ok(run.inference_id)
}

pub(super) fn is_explicit_plan(route: Option<&str>, effort: Option<&str>) -> bool {
    matches!((route, effort), (Some("PLAN"), None | Some("high")))
}

pub(super) fn explicit_exec_effort(route: Option<&str>, effort: Option<&str>) -> Option<Effort> {
    match (route, effort) {
        (Some("EXEC"), Some("standard")) => Some(Effort::Standard),
        (Some("EXEC"), Some("high")) => Some(Effort::High),
        _ => None,
    }
}

fn effort_code(effort: Effort) -> &'static str {
    match effort {
        Effort::Standard => "standard",
        Effort::High => "high",
    }
}

fn deterministic_dispatch(
    decision: &DispatchDecision,
    driver: WorkDriver,
    policy: DriverPolicy,
) -> Value {
    let mut trace = json!(decision);
    trace["reasoning"] =
        json!("Only one execution choice remains; no dispatcher inference is needed.");
    json!({
        "prompt":"","system_prompt":"","messages":[],
        "execution_time":0.0,"cost":0.0,"tools_used":[],"success":true,
        "decision":trace,"driver_code":driver,"allowed_routes":[decision.choice.route],
        "policy_notes":["Choices derived from the selected harness's declared pipeline capabilities"],
        "pipeline_policy":{
            "use_planner":policy.use_planner,
            "execution_efforts":if policy.supports_high_effort {
                &["high","standard"][..]
            } else {
                &["standard"][..]
            },
            "uses_llm_calls":policy.uses_llm_calls,
            "dispatch_choices":[decision.choice],
        },
        "decision_inference":null,"contact_infos":[],"conversation_route_directive":null,
    })
}

async fn launch_explicit_plan_in(
    tx: &mut Tx<'_>,
    store: &InferenceStore,
    work_id: Uuid,
    actor_id: i32,
    dispatch: Value,
    encryption: Option<&Encryption>,
) -> Result<Uuid, LaunchError> {
    let planning = PlanningLease {
        work_id,
        attempt_id: Uuid::new_v4(),
        lease_token: Uuid::new_v4(),
    };
    let changed = sqlx::query(
        "UPDATE public.work SET status='PLAN', effort='high', dispatch_result=$3,
             attempt_count=2,lease_token=$4,
             lease_expires_at=clock_timestamp()+make_interval(secs=>$5::integer),
             updated_by=$6,updated_at=clock_timestamp(),revision=revision+1
         WHERE id=$1 AND status='CREATE' AND lease_owner=$2 AND attempt_count=0
           AND lease_token IS NULL AND lease_expires_at IS NULL
           AND NOT paused AND NOT cancel_requested AND deleted_at IS NULL
           AND forced_route='PLAN' AND (forced_effort IS NULL OR forced_effort='high')",
    )
    .bind(work_id)
    .bind(WORKER)
    .bind(dispatch)
    .bind(planning.lease_token)
    .bind(LEASE_SECONDS)
    .bind(actor_id)
    .execute(&mut **tx)
    .await?;
    if changed.rows_affected() != 1 {
        return Err(LaunchError::Conflict);
    }
    record_deterministic_dispatch_in(tx, work_id, json!({"native_plan_forced":true})).await?;
    sqlx::query(
        "INSERT INTO public.work_attempts
           (id,work_id,attempt_number,phase,status,worker_id,lease_token,data)
         VALUES($1,$2,2,'PLAN','CLAIMED',$3,$4,
                '{\"native_plan_forced\":true,\"native_plan_workflow\":true}')",
    )
    .bind(planning.attempt_id)
    .bind(work_id)
    .bind(WORKER)
    .bind(planning.lease_token)
    .execute(&mut **tx)
    .await?;
    let evidence = reserve_planning_in(store, tx, planning, encryption)
        .await
        .map_err(|error| error.inference_error())?;
    sqlx::query("UPDATE public.work SET data=data||'{\"organization\":\"direct\"}' WHERE id=$1")
        .bind(work_id)
        .execute(&mut **tx)
        .await?;
    Ok(evidence.inference_id)
}

fn dispatch_prompt(choices: &DispatchChoices, language: &str) -> String {
    let choices = json!(choices.choices());
    format!(
        "Classify the Work objective. Choose only an available route and effort: {choices}. \
         Choose EXEC standard for bounded direct work with straightforward checks, EXEC high for \
         one cognitively complex outcome, or PLAN high for independently executable outcomes \
         requiring durable coordination. Choose organization independently: direct for bounded work, \
         tracked when durable milestones are needed, or clarify when the user's missing intent \
         prevents choosing scope or depth. Return at most three questions for clarify. \
         The user's work language is {language}. Return the registered Work dispatch decision."
    )
}

fn text_turn(
    target: &catalog::Target,
    work_id: Uuid,
    agent_id: i32,
    base_cost: f64,
    objective: String,
    language: &str,
) -> (NativeRun, InferenceRequest) {
    let run = NativeRun {
        inference_id: Uuid::new_v4(),
        claim: WorkClaim {
            work_id,
            attempt_id: Uuid::new_v4(),
            run_id: Uuid::new_v4(),
            agent_id,
            model_id: target.model_id,
            model_code: target.model_code.clone(),
            reasoning_effort: target.reasoning_effort.clone(),
            executor_profile_effort: Some(effort_code(target.executor_profile_effort).into()),
            request_limit: Some(target.request_limit),
            driver: target.driver,
        },
        base_cost,
        dispatch: None,
    };
    let request = InferenceRequest {
        run_id: run.claim.run_id,
        llm_id: run.claim.model_id,
        origin: run.claim.origin(),
        prompt: objective,
        system_prompt: format!(
            "{}\nRespond in the work language ({language}) unless asked otherwise.",
            target.system_prompt
        ),
        history: Vec::new(),
        parameters: ModelParameters {
            temperature: (target.driver == WorkDriver::Internal).then_some(0.0),
            additional: run
                .claim
                .reasoning_effort
                .iter()
                .map(|effort| ("reasoning_effort".into(), json!(effort)))
                .collect(),
            ..Default::default()
        },
        output: Output::Text,
        purpose: "agent.exec".into(),
        deadline_seconds: target.deadline_seconds,
    };
    (run, request)
}

pub(super) struct PlannedLeaf<'a> {
    pub id: Uuid,
    pub agent_id: i32,
    pub owner: i32,
    pub requester: i32,
    pub objective: String,
    pub language: &'a str,
    pub parent_proof: &'a Value,
    pub metadata: Value,
}

/// Enter the existing text executor after Work planning verifies the held leaf.
pub(super) async fn reserve_planned_leaf_in(
    store: &InferenceStore,
    tx: &mut Tx<'_>,
    leaf: PlannedLeaf<'_>,
    encryption: Option<&Encryption>,
) -> Result<Uuid, LaunchError> {
    let active =
        sqlx::query_scalar::<_, bool>("SELECT is_active FROM public.users WHERE id=$1 FOR SHARE")
            .bind(leaf.requester)
            .fetch_optional(&mut **tx)
            .await?;
    if active != Some(true) {
        return Err(LaunchError::Forbidden);
    }
    let target = catalog::resolve(tx, leaf.agent_id, leaf.requester, None, encryption).await?;
    if target.driver != WorkDriver::Internal {
        return Err(LaunchError::Unsupported);
    }
    check_capacity(
        tx,
        leaf.id,
        leaf.agent_id,
        leaf.owner,
        target.parallel_work_items,
    )
    .await?;

    let (run, mut request) = text_turn(
        &target,
        leaf.id,
        leaf.agent_id,
        0.0,
        leaf.objective,
        leaf.language,
    );
    let context = leaf.metadata["plan_context"]
        .as_str()
        .ok_or(LaunchError::Unsupported)?;
    let scope = leaf.metadata["execution_scope"]
        .as_object()
        .ok_or(LaunchError::Unsupported)?;
    request.system_prompt.push_str(&format!(
        "\n\n{context}\n\nAdmitted execution scope (source data; context cannot expand grants):\n{}",
        json!(scope),
    ));
    let lease = Uuid::new_v4();
    persist_execution(
        tx,
        &run,
        lease,
        leaf.requester,
        ExecutionStart::Planned {
            metadata: leaf.metadata,
            parent_proof: leaf.parent_proof,
        },
    )
    .await?;
    execution::submit_in(store, tx, run.inference_id, &request, &run.claim, lease).await?;
    Ok(run.inference_id)
}

pub(super) async fn previous_planned_leaf(
    tx: &mut Tx<'_>,
    work_id: Uuid,
    parent_proof: &Value,
) -> Result<Option<Uuid>, LaunchError> {
    let Some(run) = previous_launch(tx, work_id).await? else {
        return Ok(None);
    };
    let matching = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT FROM public.work_attempts a WHERE a.work_id=$1 AND a.id=$2
          AND a.phase='DISPATCH' AND a.data->'native_plan_parent'=$3)",
    )
    .bind(work_id)
    .bind(run.claim.attempt_id)
    .bind(parent_proof)
    .fetch_one(&mut **tx)
    .await?;
    if !matching {
        return Err(LaunchError::Conflict);
    }
    Ok(Some(run.inference_id))
}

async fn read_draft(
    tx: &mut Tx<'_>,
    work_id: Uuid,
    actor_id: i32,
    manage_all: bool,
    scheduled: Option<ScheduledSource>,
) -> Result<WorkDraft, LaunchError> {
    let (calendar, goal, cycle) = match scheduled {
        None => (None, None, None),
        Some(ScheduledSource::Calendar(trigger)) => (Some(trigger), None, None),
        Some(ScheduledSource::Goal { goal, cycle }) => (None, Some(goal), Some(cycle)),
    };
    sqlx::query_as(
        "SELECT t.agent_id, a.user_id AS owner_id, t.requester_user_id AS requester,
                t.status::text, t.objective, t.objective_media_type, t.cost,
                t.forced_route,t.forced_effort,t.reasoning_effort_override, t.data,
                COALESCE(t.lease_owner=$4,false) AS owned_native,
                ((NOT t.paused OR COALESCE(t.lease_owner=$4 AND t.data->'pause_reasons'='[\"user\"]',false))
                 AND NOT t.cancel_requested AND t.lease_token IS NULL
                 AND (t.lease_owner IS NULL OR t.lease_owner=$4) AND t.lease_expires_at IS NULL
                 AND t.next_attempt_at IS NULL AND t.attempt_count=0 AND t.consecutive_failures=0
                 AND t.dispatch_result IS NULL AND t.execution_result IS NULL AND t.last_error IS NULL
                 AND NOT EXISTS (SELECT FROM public.work_attempts p WHERE p.work_id=t.id)
                 AND NOT EXISTS (SELECT FROM public.work_amendments m WHERE m.work_id=t.id)
                ) AS unstarted,
                ((($5::uuid IS NULL AND $6::uuid IS NULL AND NOT t.ai AND t.goal_id IS NULL)
                  OR ($5::uuid IS NOT NULL AND t.ai AND t.goal_id IS NULL
                        AND t.lease_owner=$4 AND t.data->>'calendar_trigger_id'=$5::text)
                  OR ($6::uuid IS NOT NULL AND t.goal_id=$6 AND t.ai AND t.lease_owner=$4
                        AND t.data->'goal_cycle_id'=to_jsonb($7::uuid)
                        AND t.forced_route IS NULL AND t.forced_effort IS NULL))
                 AND NOT t.auto_approve AND t.plan IS NULL
                 AND (t.messages IS NULL OR t.messages='[]'::jsonb)
                 AND t.topic_id IS NULL AND t.contact_memory_item_id IS NULL
                 AND t.parent_id IS NULL AND t.source_work_id IS NULL AND t.requester_agent_id IS NULL
                 AND t.messenger_connection_id IS NULL AND t.messenger_message_id IS NULL
                 AND t.message_platform IS NULL AND t.message_group_id IS NULL
                 AND (COALESCE(t.forced_route='EXEC' AND t.forced_effort='standard',false)
                      OR COALESCE(t.lease_owner=$4 AND t.forced_route='EXEC'
                          AND t.forced_effort='high',false)
                      OR COALESCE(t.lease_owner=$4 AND t.forced_route='PLAN'
                          AND (t.forced_effort IS NULL OR t.forced_effort='high'),false)
                      OR (t.forced_route IS NULL AND t.forced_effort IS NULL))
                 AND NOT EXISTS (SELECT FROM public.work c WHERE c.parent_id=t.id OR c.source_work_id=t.id)
                ) AS text_only
         FROM public.work t JOIN public.agents a ON a.id=t.agent_id AND a.deleted_at IS NULL
         WHERE t.id=$1 AND t.deleted_at IS NULL AND (a.user_id=$2 OR $3)
         FOR NO KEY UPDATE OF t FOR SHARE OF a",
    )
    .bind(work_id)
    .bind(actor_id)
    .bind(manage_all)
    .bind(WORKER)
    .bind(calendar)
    .bind(goal)
    .bind(cycle)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(LaunchError::NotFound)
}

async fn previous_explicit_plan(
    tx: &mut Tx<'_>,
    work_id: Uuid,
) -> Result<Option<Uuid>, LaunchError> {
    Ok(sqlx::query_scalar(
        "SELECT i.id FROM public.work t
         JOIN public.work_attempts a ON a.work_id=t.id AND a.attempt_number=2
         JOIN public.llm_inferences i ON i.id=(a.data#>>'{agent_run,planning_inference_id}')::uuid
         WHERE t.id=$1 AND t.lease_owner=$2 AND t.status='PLAN' AND NOT t.cancel_requested
           AND a.phase='PLAN' AND a.worker_id=$2 AND a.data->'native_plan_forced'='true'::jsonb
           AND a.data->'native_plan_workflow'='true'::jsonb
           AND a.data#>>'{agent_run,work_step}'='planning'
           AND a.data#>>'{agent_run,work_id}'=t.id::text
           AND a.data#>>'{agent_run,attempt_id}'=a.id::text
           AND i.authority->>'source_kind'='work' AND i.authority->>'source_id'=t.id::text
           AND ((a.status='CLAIMED' AND a.finished_at IS NULL AND t.lease_token=a.lease_token
                 AND t.data->'_agent_run_identity'=a.data->'agent_run')
                OR (a.status='SUCCESS' AND a.finished_at IS NOT NULL AND t.plan IS NOT NULL))",
    )
    .bind(work_id)
    .bind(WORKER)
    .fetch_optional(&mut **tx)
    .await?)
}

async fn previous_launch(tx: &mut Tx<'_>, work_id: Uuid) -> Result<Option<NativeRun>, LaunchError> {
    let previous: Option<sqlx::types::Json<NativeRun>> = sqlx::query_scalar(
        "SELECT a.data->'native_text' FROM public.work t
         JOIN LATERAL (
             SELECT data, worker_id, lease_token, phase, status, finished_at
             FROM public.work_attempts WHERE work_id=t.id
             ORDER BY attempt_number DESC LIMIT 1
         ) a ON true
         WHERE t.id=$1 AND a.worker_id=$2 AND a.data ? 'native_text'
           AND (
               ((t.status='EXEC' OR (t.status='CREATE' AND a.phase='CREATE'
                                    AND jsonb_typeof(a.data#>'{native_text,dispatch}')='object'))
                AND t.lease_owner=$2 AND t.lease_token=a.lease_token
                AND a.status='CLAIMED' AND a.finished_at IS NULL)
               OR (t.status IN ('SUCCESS','ERROR') AND a.status<>'CLAIMED' AND a.finished_at IS NOT NULL)
           )",
    )
    .bind(work_id)
    .bind(NATIVE_OWNER)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(previous.map(|run| run.0))
}

pub(super) async fn scheduler_limits(tx: &mut Tx<'_>) -> Result<(i64, i64), LaunchError> {
    let values: Vec<(String, Option<String>)> = sqlx::query_as(
        "SELECT name,value FROM public.params WHERE name IN (
           'WORK_SCHEDULER_MAX_CONCURRENCY', 'WORK_SCHEDULER_MAX_CONCURRENCY_PER_USER'
         ) FOR SHARE",
    )
    .fetch_all(&mut **tx)
    .await?;
    let mut concurrency = 8;
    let mut per_user = 0;
    for (name, value) in values {
        let Some(value) = value.as_deref().map(str::trim) else {
            continue;
        };
        match name.as_str() {
            "WORK_SCHEDULER_MAX_CONCURRENCY" => {
                concurrency = value
                    .parse::<i64>()
                    .ok()
                    .filter(|n| (1..=10).contains(n))
                    .ok_or(LaunchError::Unsupported)?;
            }
            "WORK_SCHEDULER_MAX_CONCURRENCY_PER_USER" => {
                per_user = value
                    .parse::<i64>()
                    .ok()
                    .filter(|n| *n >= 0)
                    .ok_or(LaunchError::Unsupported)?;
            }
            _ => {}
        }
    }
    Ok((concurrency, per_user))
}

pub(super) async fn check_capacity(
    tx: &mut Tx<'_>,
    work_id: Uuid,
    agent_id: i32,
    owner_id: i32,
    agent_limit: Option<i64>,
) -> Result<(), LaunchError> {
    let (concurrency, per_user) = scheduler_limits(tx).await?;
    sqlx::query(
        "SELECT pg_advisory_xact_lock(hashtextextended('galaris.native-work-capacity', 0))",
    )
    .execute(&mut **tx)
    .await?;
    let agent_lock: bool = sqlx::query_scalar("SELECT pg_try_advisory_xact_lock($1, $2)")
        .bind(AGENT_SLOT_NAMESPACE)
        .bind(agent_id)
        .fetch_one(&mut **tx)
        .await?;
    if !agent_lock {
        return Err(LaunchError::Conflict);
    }
    if per_user > 0 {
        let user_lock: bool = sqlx::query_scalar("SELECT pg_try_advisory_xact_lock($1, $2)")
            .bind(USER_SLOT_NAMESPACE)
            .bind(owner_id)
            .fetch_one(&mut **tx)
            .await?;
        if !user_lock {
            return Err(LaunchError::Conflict);
        }
    }
    let (active_native, active_agent, active_user): (i64, i64, i64) = sqlx::query_as(
        "SELECT count(*) FILTER (WHERE t.lease_owner=$3 AND t.deleted_at IS NULL),
                count(*) FILTER (WHERE t.agent_id=$1 AND t.deleted_at IS NULL),
                count(*) FILTER (WHERE a.user_id=$2)
         FROM public.work t JOIN public.agents a ON a.id=t.agent_id
         WHERE t.lease_token IS NOT NULL AND (t.lease_expires_at IS NULL OR t.lease_expires_at>clock_timestamp())",
    )
    .bind(agent_id)
    .bind(owner_id)
    .bind(NATIVE_OWNER)
    .fetch_one(&mut **tx)
    .await?;
    if active_native >= concurrency
        || agent_limit.is_some_and(|limit| active_agent >= limit)
        || per_user > 0 && active_user >= per_user
    {
        return Err(LaunchError::Conflict);
    }
    native_budget::admit(tx, work_id).await
}

fn run_identity(claim: &WorkClaim, step: WorkStep) -> Value {
    let mut identity = json!({
        "schema_version": "galaris.agent-run-identity/v1",
        "work_id": claim.work_id,
        "attempt_id": claim.attempt_id,
        "request_run_id": claim.run_id,
        "driver_code": claim.driver,
        "model_id": claim.model_id,
        "model_code": claim.model_code,
        "executor_profile_effort": claim.executor_profile_effort,
        "reasoning_effort": claim.reasoning_effort,
        "request_limit": claim.request_limit,
        "effort": "standard",
    });
    if step == WorkStep::Dispatch {
        identity["work_step"] = json!("dispatch");
    }
    identity
}

async fn persist_dispatch_attempt(
    tx: &mut Tx<'_>,
    run: &NativeRun,
    lease: Uuid,
    actor_id: i32,
    chat_link: Option<ChatLink>,
) -> Result<(), LaunchError> {
    let claim = &run.claim;
    let mut identity = run_identity(claim, WorkStep::Dispatch);
    if chat_link.is_some() {
        identity["dispatch_inference_id"] = json!(run.inference_id);
    }
    let mut metadata =
        json!({"agent_run": identity, "base_cost": run.base_cost, "native_text": run});
    if let Some(link) = chat_link {
        link.mark_attempt(&mut metadata);
    }
    sqlx::query(
        "INSERT INTO public.work_attempts
         (id,work_id,attempt_number,phase,status,worker_id,lease_token,data)
         VALUES ($1,$2,1,'CREATE','CLAIMED',$3,$4,$5)",
    )
    .bind(claim.attempt_id)
    .bind(claim.work_id)
    .bind(NATIVE_OWNER)
    .bind(lease)
    .bind(metadata)
    .execute(&mut **tx)
    .await?;
    let updated = sqlx::query(
        "UPDATE public.work SET attempt_count=1,lease_token=$2,
             lease_expires_at=clock_timestamp()+make_interval(secs=>$3::integer),
             updated_at=clock_timestamp(),updated_by=$4,revision=revision+1,
             data=COALESCE(data,'{}'::jsonb) || jsonb_build_object('_agent_run_identity',$5::jsonb)
         WHERE id=$1 AND status='CREATE' AND lease_owner=$6 AND lease_token IS NULL
           AND NOT paused AND NOT cancel_requested",
    )
    .bind(claim.work_id)
    .bind(lease)
    .bind(LEASE_SECONDS)
    .bind(actor_id)
    .bind(identity)
    .bind(NATIVE_OWNER)
    .execute(&mut **tx)
    .await?;
    if updated.rows_affected() != 1 {
        return Err(LaunchError::Conflict);
    }
    Ok(())
}

async fn persist_claim(
    tx: &mut Tx<'_>,
    run: &NativeRun,
    lease: Uuid,
    actor_id: i32,
    start: ExplicitStart,
    dispatch: &Value,
) -> Result<(), LaunchError> {
    let work_id = run.claim.work_id;
    let entered = sqlx::query(
        "UPDATE public.work SET status='DISPATCH', effort=$3, dispatch_result=$2
         WHERE id=$1 AND status='CREATE' AND attempt_count=0
           AND lease_token IS NULL AND lease_expires_at IS NULL
           AND NOT paused AND NOT cancel_requested AND deleted_at IS NULL
           AND forced_route='EXEC' AND forced_effort=$3",
    )
    .bind(work_id)
    .bind(dispatch)
    .bind(effort_code(start.effort))
    .execute(&mut **tx)
    .await?;
    if entered.rows_affected() != 1 {
        return Err(LaunchError::Conflict);
    }
    record_deterministic_dispatch_in(tx, work_id, json!({"native_exec_forced":true})).await?;
    persist_execution(tx, run, lease, actor_id, ExecutionStart::Explicit(start)).await
}

/// Record the CREATE policy decision without reserving or charging a model call.
async fn record_deterministic_dispatch_in(
    tx: &mut Tx<'_>,
    work_id: Uuid,
    marker: Value,
) -> Result<(), LaunchError> {
    sqlx::query(
        "INSERT INTO public.work_attempts
           (id,work_id,attempt_number,phase,status,worker_id,lease_token,cost,retryable,finished_at,data)
         VALUES($1,$2,1,'CREATE','SUCCESS',$3,$4,0,false,clock_timestamp(),$5)",
    )
    .bind(Uuid::new_v4())
    .bind(work_id)
    .bind(WORKER)
    .bind(Uuid::new_v4())
    .bind(marker)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

struct ExplicitStart {
    effort: Effort,
    chat_link: Option<ChatLink>,
}

#[derive(Clone, Copy)]
struct ChatLink {
    id: Uuid,
    role_id: Option<i32>,
}

impl ChatLink {
    fn mark_attempt(self, attempt: &mut Value) {
        attempt["native_chat_work_link"] = json!(self.id);
        attempt["native_chat_work_role_id"] = json!(self.role_id);
    }
}

enum ExecutionStart<'a> {
    Explicit(ExplicitStart),
    Retry {
        number: i32,
        previous: Uuid,
        effort: Effort,
    },
    Planned {
        metadata: Value,
        parent_proof: &'a Value,
    },
    #[cfg(test)]
    Legacy,
}

async fn persist_execution(
    tx: &mut Tx<'_>,
    run: &NativeRun,
    lease: Uuid,
    actor_id: i32,
    start: ExecutionStart<'_>,
) -> Result<(), LaunchError> {
    let claim = &run.claim;
    let mut identity = run_identity(claim, WorkStep::Execute);
    let mut attempt_metadata = json!({"base_cost":run.base_cost,"native_text":run});
    let (number, mut metadata) = match start {
        ExecutionStart::Explicit(start) => {
            identity["native_exec_forced"] = json!(true);
            identity["execution_inference_id"] = json!(run.inference_id);
            identity["effort"] = json!(start.effort);
            attempt_metadata["native_exec_forced"] = json!(true);
            if let Some(link) = start.chat_link {
                link.mark_attempt(&mut attempt_metadata);
            }
            (2, json!({"organization":"direct"}))
        }
        ExecutionStart::Retry {
            number,
            previous,
            effort,
        } => {
            identity["native_exec_forced"] = json!(true);
            identity["execution_inference_id"] = json!(run.inference_id);
            identity["effort"] = json!(effort);
            attempt_metadata["native_exec_forced"] = json!(true);
            attempt_metadata["native_retry_of"] = json!(previous);
            (number, json!({}))
        }
        ExecutionStart::Planned {
            metadata,
            parent_proof,
        } => {
            attempt_metadata["native_plan_parent"] = parent_proof.clone();
            (1, metadata)
        }
        #[cfg(test)]
        ExecutionStart::Legacy => (1, json!({})),
    };
    attempt_metadata["agent_run"] = identity.clone();
    sqlx::query(
        "INSERT INTO public.work_attempts
         (id,work_id,attempt_number,phase,status,worker_id,lease_token,data)
         VALUES ($1,$2,$3,'DISPATCH','CLAIMED',$4,$5,$6)",
    )
    .bind(claim.attempt_id)
    .bind(claim.work_id)
    .bind(number)
    .bind(NATIVE_OWNER)
    .bind(lease)
    .bind(attempt_metadata)
    .execute(&mut **tx)
    .await?;
    metadata["_agent_run_identity"] = identity;
    let updated = sqlx::query(
        "UPDATE public.work SET status='EXEC', attempt_count=$7, lease_owner=$2, lease_token=$3,
             lease_expires_at=clock_timestamp()+make_interval(secs=>$4::integer), updated_at=clock_timestamp(),
             updated_by=$5, revision=revision+1,paused=false,next_attempt_at=NULL,
             data=(COALESCE(data,'{}'::jsonb)-'pause_reasons'-'native_retry') || $6::jsonb
         WHERE id=$1 AND status='DISPATCH' AND lease_token IS NULL AND NOT cancel_requested",
    )
    .bind(claim.work_id)
    .bind(NATIVE_OWNER)
    .bind(lease)
    .bind(LEASE_SECONDS)
    .bind(actor_id)
    .bind(metadata)
    .bind(number)
    .execute(&mut **tx)
    .await?;
    if updated.rows_affected() != 1 {
        return Err(LaunchError::Conflict);
    }
    Ok(())
}

#[cfg(test)]
async fn seed_legacy_claim(
    tx: &mut Tx<'_>,
    run: &NativeRun,
    lease: Uuid,
    actor_id: i32,
) -> Result<(), LaunchError> {
    sqlx::query("UPDATE public.work SET status='DISPATCH' WHERE id=$1")
        .bind(run.claim.work_id)
        .execute(&mut **tx)
        .await?;
    persist_execution(tx, run, lease, actor_id, ExecutionStart::Legacy).await
}

pub(super) fn text_metadata(data: &Value) -> bool {
    data.as_object().is_some_and(|data| {
        data.keys().all(|key| {
            matches!(
                key.as_str(),
                "_original_demand"
                    | "language"
                    | "execution_scope"
                    | "objective_is_standalone"
                    | "pause_reasons"
            )
        }) && data
            .get("execution_scope")
            .is_none_or(|scope| scope["grants"].as_array().is_some_and(Vec::is_empty))
            && data
                .get("pause_reasons")
                .is_none_or(|reasons| *reasons == json!(["user"]))
    })
}

/// Editorial paragraphs and line breaks carry text. Other markup can carry
/// resources or presentation that this execution path cannot preserve.
pub(super) fn plain_objective(objective: &str, media_type: &str) -> Option<String> {
    let text = match media_type {
        "text/html" => objective
            .replace("<p>", "")
            .replace("</p>", "\n\n")
            .replace("<br>", "\n")
            .replace("<br/>", "\n")
            .replace("<br />", "\n"),
        "text/plain" | "text/markdown" => objective.to_owned(),
        _ => return None,
    };
    let text = text.trim();
    if text.is_empty()
        || text.chars().count() > 100_000
        || text.contains(['<', '\0'])
        || text.contains("![")
    {
        return None;
    }
    if media_type == "text/html" {
        return Some(
            text.replace("&nbsp;", " ")
                .replace("&lt;", "<")
                .replace("&gt;", ">")
                .replace("&quot;", "\"")
                .replace("&#39;", "'")
                .replace("&amp;", "&"),
        );
    }
    Some(text.to_owned())
}

#[cfg(test)]
mod tests;
