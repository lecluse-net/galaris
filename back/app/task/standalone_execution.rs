//! Own the admission, lease, and result of an operator-selected direct Task.
//! Public Task fields are neither a Dispatcher receipt nor a native claim.

use std::future::Future;
use std::time::{Duration, SystemTime};

use chrono::{DateTime, Utc};
use galaris_database::{Error, PgConnection, Postgres, Row, Transaction, query, query_scalar};
use galaris_editorial::visible_text;
use galaris_llm::{
    conversation_admission::ConversationAuthorizer,
    standalone_responses::{self as provider, Slot, State, Submission},
};
use galaris_params::ParameterEncryption;
use serde_json::{Value, json};

use crate::{TaskAuthorization, run_control, scheduler_budget as budget,
            scheduler_outcome, scheduler_storage, standalone_retry};

#[path = "standalone_recovery.rs"]
mod recovery;
pub use recovery::{Pending, accept_interrupt, live_interrupt, pending};

type Tx<'a> = Transaction<'a, Postgres>;
pub(super) const WORKER: &str = "standalone-task/v1";
const INSTRUCTIONS: &str = "Answer the task with text only. No tools or access to external resources are available.";

const SELECTION: &str = "
    t.status::text AS phase, t.objective, t.lifecycle_timing, t.attempt_count,
           t.lease_token::text AS lease, t.lease_owner,
           coalesce(t.lease_expires_at<=clock_timestamp(), false) AS expired,
           t.agent_id, t.requester_user_id, a.profile_id,
           CASE WHEN t.data->>'language' = 'fr' THEN 'fr' ELSE 'en' END AS language,
           t.data->'_agent_run_identity' AS identity,
           t.data->'_standalone_manual_retry' AS manual_retry,
           encode(sha256(convert_to(jsonb_build_array(t.id,t.objective,t.agent_id,t.requester_user_id,
              a.authorization_version,t.objective_media_type)::text,'UTF8')), 'hex') AS binding";

// Shared by discovery and the locked selector. Discovery never substitutes
// for the live requester/model checks or authorizes using a scan snapshot.
const ELIGIBILITY: &str = "
    JOIN public.agents a ON a.id=t.agent_id
    JOIN public.users u ON u.id=t.requester_user_id AND u.id=a.user_id
    WHERE t.deleted_at IS NULL AND a.deleted_at IS NULL
      AND u.is_active AND NOT u.invitation_pending
      AND t.created_by=t.requester_user_id AND t.ai AND NOT t.paused AND NOT t.cancel_requested
      AND t.cost=0.0 AND nullif(btrim(t.feedback),'') IS NULL
      AND t.parent_id IS NULL AND t.source_task_id IS NULL AND t.goal_id IS NULL AND t.topic_id IS NULL
      AND t.contact_memory_item_id IS NULL AND t.requester_agent_id IS NULL
      AND t.messenger_connection_id IS NULL AND t.messenger_message_id IS NULL
      AND t.message_platform IS NULL AND t.message_group_id IS NULL
      AND t.dispatch_result IS NULL AND t.execution_result IS NULL AND t.plan IS NULL
      AND (t.messages IS NULL OR t.messages='[]'::jsonb)
      AND a.agent_driver='internal' AND a.task_harness_id IS NULL AND a.fallback_profile_id IS NULL
      AND nullif(btrim(a.personality),'') IS NULL AND nullif(btrim(a.job_description),'') IS NULL
      AND t.effort='standard' AND t.reasoning_effort_override IS NULL AND t.forced_effort IS NULL
      AND t.forced_route IS NULL AND NOT t.auto_approve AND t.objective_media_type='text/html'
      AND (t.next_attempt_at IS NULL OR t.next_attempt_at <= clock_timestamp())
      AND t.data #> '{execution_scope,grants}' = '[]'::jsonb
      AND t.data #>> '{execution_scope,source_task_id}' = t.id::text
      AND t.data #>> '{execution_scope,delivery_owner_task_id}' = t.id::text
      AND NOT EXISTS (SELECT 1 FROM public.tasks child
                       WHERE (child.parent_id=t.id OR child.source_task_id=t.id) AND child.deleted_at IS NULL)
      AND (CASE WHEN jsonb_typeof(t.data)='object' THEN
         t.data - ARRAY['_original_demand','execution_scope','language','_agent_run_identity','_startup_timing',
                        '_standalone_manual_retry']
         ELSE coalesce(t.data,'{}'::jsonb) END)='{}'::jsonb
      AND (t.status='DISPATCH' OR NOT (t.data ? '_standalone_manual_retry'))
      AND NOT EXISTS (
          SELECT 1 FROM public.skills s
          LEFT JOIN public.agent_skills direct ON direct.skill_id=s.id AND direct.agent_id=a.id
          LEFT JOIN public.agent_skill_categories category
            ON category.category_id=s.category_id AND category.agent_id=a.id
          WHERE s.enabled AND s.deleted_at IS NULL AND (
              s.owner_agent_id=a.id OR (s.owner_agent_id IS NULL
                  AND coalesce(direct.active, category.active, s.global_enabled))))
      AND NOT EXISTS (SELECT 1 FROM public.runtime_action_permissions permission
                       WHERE permission.agent_id=a.id AND permission.allowed AND permission.revoked_at IS NULL)";

// Traverse a bounded raw index window before applying the eligibility predicate.
// Limiting after filtering could inspect the entire table every idle tick and
// would not tell us how far to advance when a page has zero eligible entries.
const SCAN_START: &str = "
    WITH page AS MATERIALIZED (
        SELECT id, created_at
          FROM public.tasks
         WHERE deleted_at IS NULL
           AND (created_at, id) > ($1::text::timestamptz, $2::text::uuid)
           AND created_at <= $3::text::timestamptz
         ORDER BY created_at, id
         LIMIT $4
    ), selectable AS (
        SELECT t.id FROM page p JOIN public.tasks t ON t.id=p.id";
const SCAN_END: &str = "
       AND (
           (t.status='CREATE' AND t.lease_token IS NULL AND t.attempt_count=0
                AND t.data->'_agent_run_identity' IS NULL)
           OR (t.status='DISPATCH' AND t.lease_token IS NULL
                AND t.data ? '_standalone_manual_retry')
           OR (t.status='EXEC' AND t.lease_token IS NOT NULL AND t.lease_owner=$5
                AND t.lease_expires_at <= clock_timestamp()
                AND t.data->'_agent_run_identity'->>'task_admission'=$5)
       )
    ), plan_candidates AS (
        SELECT t.id FROM page p JOIN public.tasks t ON t.id=p.id WHERE ";
const SCAN_LEGACY: &str = "
    ), legacy_candidates AS (
        SELECT t.id FROM page p JOIN public.tasks t ON t.id=p.id WHERE ";
const SCAN_SELECT: &str = ")
    SELECT p.id::text, to_jsonb(p.created_at) #>> '{}' AS created,
           (EXISTS (SELECT 1 FROM selectable WHERE selectable.id=p.id) OR
            EXISTS (SELECT 1 FROM legacy_candidates WHERE legacy_candidates.id=p.id)) AS selectable,
           EXISTS (SELECT 1 FROM plan_candidates WHERE plan_candidates.id=p.id) AS plan_candidate
      FROM page p ORDER BY p.created_at, p.id";

const SCAN_SIZE: i64 = 32;

/// A browser RUN is a wakeup, not a reservation. Reuse the direct worker's
/// shape and provenance, and let its actual claim recheck every live fence.
pub(super) async fn interactive_candidate(tx: &mut Tx<'_>, task: &str) -> Result<Option<i32>, Error> {
    let sql = format!("SELECT {SELECTION} FROM public.tasks t {ELIGIBILITY} AND t.id=$1::text::uuid");
    let row = query(&sql).bind(task).fetch_optional(&mut **tx).await?;
    let Some(row) = row else { return Ok(None) };
    let objective: Option<String> = row.try_get("objective")?;
    if objective.as_deref().and_then(prompt).is_none() {
        return Ok(None);
    }
    let lease: Option<&str> = row.try_get("lease")?;
    let identity: Option<Value> = row.try_get("identity")?;
    let ready = match (row.try_get::<&str, _>("phase")?, lease) {
        ("CREATE", None) if identity.is_none() && row.try_get::<i32, _>("attempt_count")? == 0 => {
            provider::direct_task_model(tx, row.try_get("profile_id")?, false).await?.is_some()
        }
        ("EXEC", Some(lease)) if row.try_get::<Option<&str>, _>("lease_owner")? == Some(WORKER) => {
            let Some(trace) = identity.filter(|trace| {
                trace["task_admission"] == WORKER && trace["request_run_id"].as_str().is_some_and(|run| !run.is_empty())
            }) else { return Ok(None) };
            if trace["binding"].as_str() != Some(row.try_get("binding")?)
                || trace["language"].as_str() != Some(row.try_get("language")?)
            { return Ok(None); }
            query_scalar("SELECT EXISTS (SELECT 1 FROM public.task_attempts
                WHERE task_id=$1::text::uuid AND lease_token=$2::text::uuid AND worker_id=$3
                   AND phase='EXEC' AND status='CLAIMED' AND finished_at IS NULL AND data->'agent_run'=$4::jsonb)")
                .bind(task).bind(lease).bind(WORKER).bind(trace).fetch_one(&mut **tx).await?
        }
        _ => false,
    };
    Ok(ready.then_some(row.try_get("requester_user_id")?))
}

/// One finite sweep of the queue. A timestamp fence lets it reach older
/// work again even if new Tasks are created faster than they can be handled.
pub struct StandaloneScan {
    horizon: String,
    after_time: String,
    after_id: String,
}

pub struct StandalonePage {
    pub candidates: Vec<StandaloneCandidate>,
    pub end: bool,
}

pub enum StandaloneCandidate {
    Direct(String),
    Plan(String),
}

impl StandaloneScan {
    pub async fn begin(db: &mut PgConnection) -> Result<Self, Error> {
        let horizon = query_scalar("SELECT to_jsonb(clock_timestamp()) #>> '{}'")
            .fetch_one(db).await?;
        Ok(Self {
            horizon,
            after_time: "-infinity".into(),
            after_id: "00000000-0000-0000-0000-000000000000".into(),
        })
    }

    pub async fn next(&mut self, db: &mut PgConnection) -> Result<StandalonePage, Error> {
        let plan = crate::standalone_plan::scan_predicate();
        let legacy = crate::standalone_legacy_terminal::CANDIDATE;
        let sql = format!("{SCAN_START}{ELIGIBILITY}{SCAN_END}{plan}{SCAN_LEGACY}{legacy}{SCAN_SELECT}");
        let rows = query(&sql).bind(&self.after_time).bind(&self.after_id)
            .bind(&self.horizon).bind(SCAN_SIZE).bind(WORKER)
            .fetch_all(db).await?;
        let mut candidates = Vec::new();
        for row in &rows {
            if row.try_get("plan_candidate")? {
                candidates.push(StandaloneCandidate::Plan(row.try_get("id")?));
            } else if row.try_get("selectable")? {
                candidates.push(StandaloneCandidate::Direct(row.try_get("id")?));
            }
        }
        if let Some(last) = rows.last() {
            self.after_time = last.try_get("created")?;
            self.after_id = last.try_get("id")?;
        }
        Ok(StandalonePage { candidates, end: rows.len() < SCAN_SIZE as usize })
    }
}

const LEASE_ATTEMPT: &str = "
    SELECT id::text AS attempt, data->'agent_run' AS trace
      FROM public.task_attempts WHERE task_id=$1::text::uuid AND lease_token=$2::text::uuid
       AND worker_id=$3 AND phase='EXEC' AND status='CLAIMED' AND finished_at IS NULL
      FOR NO KEY UPDATE";

pub struct Claim {
    pub task: String,
    pub lease: String,
    pub attempt: String,
    pub run: String,
    pub model: i32,
    pub(crate) model_name: String,
    pub(crate) model_code: String,
    profile: Option<i32>,
    reasoning_effort: Option<String>,
    agent: i32,
    requester: i32,
    binding: String,
    language: String,
    seconds: i32,
    can_interrupt: bool,
}

impl Claim {
    pub fn slot(&self) -> Slot<'_> {
        Slot { run: &self.run, task: &self.task, attempt: &self.attempt, agent: self.agent }
    }
}

pub enum Admission {
    Claimed(Claim),
    Immutable,
    Ineligible,
    Busy,
    ProviderUnavailable,
}

/// Root composition supplies the core Authorize port, holding the live account
/// and TASK_EDIT grant before the Task lock. Task never imports Agent or auth internals.
pub trait RequesterPolicy {
    fn allow(
        tx: &mut Transaction<'_, Postgres>,
        requester: i32,
    ) -> impl Future<Output = Result<bool, Error>>;

    fn allow_recovery(
        tx: &mut Transaction<'_, Postgres>,
        authority: &crate::native_call_recovery::Authority,
    ) -> impl Future<Output = Result<bool, Error>>;
}

fn violation(message: &str) -> Error { Error::Protocol(message.into()) }

fn prompt(objective: &str) -> Option<String> {
    if objective.len() > 64_000 {
        return None;
    }
    let lower = objective.to_ascii_lowercase();
    if ["<img", "<video", "<audio", "<iframe", "<object", "<embed", "<a "].iter()
        .any(|element| lower.contains(element))
    {
        return None;
    }
    let text = visible_text(objective, false).ok()?;
    let text = text.trim();
    (!text.is_empty() && text.len() <= 16_000).then(|| text.to_owned())
}

async fn selected(tx: &mut Tx<'_>, task: &str, immediate: bool) -> Result<Option<galaris_database::PgRow>, Error> {
    let sql = format!(
        "SELECT {SELECTION} FROM public.tasks t {ELIGIBILITY}
           AND t.id=$1::text::uuid FOR NO KEY UPDATE OF t {} FOR SHARE OF a,u",
        if immediate { "SKIP LOCKED" } else { "" },
    );
    query(&sql).bind(task).fetch_optional(&mut **tx).await
}

/// Check the exact standalone admission shape before reporting an accepted
/// manual retry. The claim rechecks these read-only facts after the commit.
pub(super) async fn retry_ready(tx: &mut Tx<'_>, task: &str) -> Result<Option<i32>, Error> {
    let Some(row) = selected(tx, task, false).await? else { return Ok(None) };
    let marker: Option<Value> = row.try_get("manual_retry")?;
    if row.try_get::<&str, _>("phase")? != "DISPATCH"
        || row.try_get::<Option<&str>, _>("lease")?.is_some()
        || row.try_get::<Option<&str>, _>("objective")?.and_then(prompt).is_none()
        || !standalone_retry::check(tx, task, marker.as_ref(), row.try_get("binding")?).await?
        || provider::direct_task_model(tx, row.try_get("profile_id")?, false).await?.is_none()
    {
        return Ok(None);
    }
    Ok(Some(row.try_get("requester_user_id")?))
}

pub async fn claim<P: RequesterPolicy>(tx: &mut Tx<'_>, task: &str) -> Result<Admission, Error> {
    let position = query(
        "SELECT status::text AS phase, requester_user_id FROM public.tasks
          WHERE id=$1::text::uuid AND deleted_at IS NULL",
    ).bind(task).fetch_optional(&mut **tx).await?;
    let Some(position) = position else { return Ok(Admission::Ineligible) };
    let Some(requester) = position.try_get::<Option<i32>, _>("requester_user_id")? else {
        return Ok(Admission::Ineligible);
    };
    if !P::allow(tx, requester).await? {
        return Ok(Admission::Ineligible);
    }
    if matches!(position.try_get::<&str, _>("phase")?, "SUCCESS" | "ERROR") {
        return Ok(Admission::Immutable);
    }
    let Some(row) = selected(tx, task, true).await? else {
        return Ok(Admission::Ineligible);
    };
    let objective: Option<String> = row.try_get("objective")?;
    let Some(objective) = objective.filter(|objective| prompt(objective).is_some()) else {
        return Ok(Admission::Ineligible);
    };
    let phase: &str = row.try_get("phase")?;
    let agent: i32 = row.try_get("agent_id")?;
    if requester != row.try_get::<i32, _>("requester_user_id")? {
        return Ok(Admission::Ineligible);
    }
    let binding: String = row.try_get("binding")?;
    let language: String = row.try_get("language")?;
    if !scheduler_storage::lock_standalone_agent(tx, agent, task).await? {
        return Ok(Admission::Busy);
    }
    let (limits, seconds) = budget::standalone_limits(tx).await?;
    let lease: Option<String> = row.try_get("lease")?;
    let identity: Option<Value> = row.try_get("identity")?;
    let marker: Option<Value> = row.try_get("manual_retry")?;
    let explicit_retry = phase == "DISPATCH" && lease.is_none()
        && standalone_retry::check(tx, task, marker.as_ref(), &binding).await?;
    let (lease, trace, attempt) = match (phase, lease) {
        ("CREATE" | "DISPATCH", None)
            if explicit_retry || (phase == "CREATE" && identity.is_none()
                && row.try_get::<i32, _>("attempt_count")? == 0) =>
        {
            if !matches!(budget::admit(tx, task, agent, None, DateTime::<Utc>::from(SystemTime::now()), &limits).await?,
                         budget::Decision::Admit {..}) {
                return Ok(Admission::Busy);
            }
            let Some(model) = provider::direct_task_model(tx, row.try_get("profile_id")?, false).await? else {
                return Ok(Admission::ProviderUnavailable);
            };
            let cycle: String = query_scalar("SELECT gen_random_uuid()::text").fetch_one(&mut **tx).await?;
            let lease = scheduler_storage::record_standalone(
                tx, task, requester, "EXEC", row.try_get("lifecycle_timing")?, seconds,
            ).await?;
            if explicit_retry {
                let marker = marker.as_ref().ok_or_else(|| violation("missing Task retry admission"))?;
                standalone_retry::consume(tx, task, &lease, marker).await?;
            }
            let trace = json!({
                "request_run_id": cycle, "driver_code": "internal", "task_admission": WORKER,
                "model_id": model.id, "model_code": model.code, "model_name": model.name,
                "executor_profile_id": model.profile_id,
                "reasoning_effort": model.reasoning_effort, "executor_profile_effort": "standard",
                "binding": binding, "language": language,
                "call_recovery": true, "local_interrupt": true,
            });
            let projection = run_control::activate_standalone(
                tx, task, requester, lease.clone(), objective, trace.clone(),
            ).await?;
            let Some(attempt) = projection["attempt_id"].as_str().filter(|_| projection["state"] == "saved") else {
                return Err(violation("native Task lease did not bind an attempt"));
            };
            (lease, trace, attempt.to_owned())
        }
        ("EXEC", Some(old)) if row.try_get::<Option<&str>, _>("lease_owner")? == Some(WORKER) => {
            if !row.try_get::<bool, _>("expired")? {
                return Ok(Admission::Busy);
            }
            let prior = query(LEASE_ATTEMPT).bind(task).bind(&old).bind(WORKER)
                .fetch_optional(&mut **tx).await?;
            let Some(prior) = prior else { return Err(violation("standalone Task lease lost its attempt")); };
            let trace: Value = prior.try_get("trace")?;
            if identity.as_ref() != Some(&trace) || trace["task_admission"] != WORKER
                || trace["binding"] != binding || trace["language"] != language
            {
                return Ok(Admission::Ineligible);
            }
            let attempt: String = prior.try_get("attempt")?;
            // Resume the same attempt and slot, issuing a new fence. A process
            // that lost the old lease cannot apply an outcome with its old token.
            let lease: String = query_scalar(
                "UPDATE public.tasks SET lease_token=gen_random_uuid(),
                       lease_expires_at=clock_timestamp()+$3::integer*interval '1 second',
                       revision=revision+1, updated_at=clock_timestamp()
                  WHERE id=$1::text::uuid AND lease_token=$2::text::uuid RETURNING lease_token::text",
            ).bind(task).bind(&old).bind(seconds).fetch_one(&mut **tx).await?;
            let updated = query(
                "UPDATE public.task_attempts SET lease_token=$2::text::uuid WHERE id=$1::text::uuid",
            ).bind(&attempt).bind(&lease).execute(&mut **tx).await?;
            if updated.rows_affected() != 1 {
                return Err(violation("standalone Task could not restore its attempt fence"));
            }
            (lease, trace, attempt)
        }
        _ => return Ok(Admission::Ineligible),
    };
    let string = |key| trace[key].as_str().filter(|value| !value.is_empty()).map(str::to_owned)
        .ok_or_else(|| violation("standalone Task trace is incomplete"));
    let model = trace["model_id"].as_i64().and_then(|value| i32::try_from(value).ok())
        .ok_or_else(|| violation("standalone Task trace has no resolved model"))?;
    let profile = trace["executor_profile_id"].as_i64().and_then(|value| i32::try_from(value).ok());
    let reasoning_effort = trace["reasoning_effort"].as_str().map(str::to_owned);
    if (!trace["executor_profile_id"].is_null() && profile.is_none())
        || (!trace["reasoning_effort"].is_null() && (reasoning_effort.is_none() || profile.is_none()))
    {
        return Err(violation("invalid standalone Task profile binding"));
    }
    Ok(Admission::Claimed(Claim {
        task: task.to_owned(), lease, attempt, run: string("request_run_id")?,
        model, model_code: string("model_code")?, model_name: string("model_name")?,
        profile, reasoning_effort,
        agent, requester, binding, language, seconds,
        can_interrupt: trace["call_recovery"] == true && trace["local_interrupt"] == true,
    }))
}

async fn authority(tx: &mut Tx<'_>, claim: &Claim) -> Result<Option<galaris_database::PgRow>, Error> {
    let Some(row) = selected(tx, &claim.task, false).await? else { return Ok(None) };
    if row.try_get::<&str, _>("phase")? != "EXEC"
        || row.try_get::<Option<&str>, _>("lease_owner")? != Some(WORKER)
        || row.try_get::<Option<&str>, _>("lease")? != Some(&claim.lease)
        || row.try_get::<bool, _>("expired")?
        || row.try_get::<&str, _>("binding")? != claim.binding
        || row.try_get::<&str, _>("language")? != claim.language
    {
        return Ok(None);
    }
    let attempt = query(LEASE_ATTEMPT).bind(&claim.task).bind(&claim.lease).bind(WORKER)
        .fetch_optional(&mut **tx).await?;
    let Some(attempt) = attempt else { return Ok(None) };
    let trace: Value = attempt.try_get("trace")?;
    if attempt.try_get::<&str, _>("attempt")? != claim.attempt
        || row.try_get::<Option<Value>, _>("identity")?.as_ref() != Some(&trace)
        || trace["request_run_id"].as_str() != Some(&claim.run)
    {
        return Ok(None);
    }
    Ok(Some(row))
}

pub enum Next {
    Send(Submission),
    Receipt(State),
    Rejected(String),
    Lost,
}

pub async fn next<C: ConversationAuthorizer, P: RequesterPolicy>(
    tx: &mut Tx<'_>, claim: &Claim, encryption: &ParameterEncryption,
) -> Result<Next, Error> {
    if !P::allow(tx, claim.requester).await? {
        return Ok(Next::Lost);
    }
    // For a new call, lock the provider before Task locks just like physical
    // admission. An occupied slot never has to resolve credentials or a profile.
    let (profile, model) = if provider::occupied(tx, &claim.run).await? {
        (None, None)
    } else {
        let profile: Option<i32> = query_scalar("SELECT profile_id FROM public.agents WHERE id=$1")
            .bind(claim.agent).fetch_optional(&mut **tx).await?.flatten();
        (profile, provider::direct_task_model(tx, profile, true).await?)
    };
    let Some(row) = authority(tx, claim).await? else { return Ok(Next::Lost) };
    // At this boundary there is no locally-owned transport, either before
    // admission or after reconnecting to a previously occupied slot.
    recovery::refuse_pending(tx, claim).await?;
    let receipt = provider::receipt(tx, &claim.slot(), claim.model).await?;
    if !matches!(receipt, State::Unsubmitted) {
        return Ok(Next::Receipt(receipt));
    }
    let Some(model) = model else {
        return Ok(Next::Rejected("The admitted model is no longer available.".into()));
    };
    if row.try_get::<Option<i32>, _>("profile_id")? != profile
        || model.id != claim.model || model.code != claim.model_code || model.name != claim.model_name
        || claim.profile.is_some_and(|profile| profile != model.profile_id)
        || model.reasoning_effort != claim.reasoning_effort
    {
        return Ok(Next::Rejected("The admitted model changed before submission.".into()));
    }
    let Ok(key) = encryption.decrypt_credential(&model.encrypted_key) else {
        return Ok(Next::Rejected("The standalone model has no authenticated API credential.".into()));
    };
    let objective: String = row.try_get("objective")?;
    let Some(prompt) = prompt(&objective) else { return Ok(Next::Lost) };
    let instructions = if claim.language == "fr" {
        "Réponds à la demande uniquement en texte. Aucun outil ni accès à des ressources externes n’est disponible."
    } else { INSTRUCTIONS };
    let next = provider::reserve::<TaskAuthorization, C>(
        tx, &claim.slot(), model, key, prompt, instructions.to_owned(),
        Duration::from_secs((claim.seconds - 5).min(60) as u64),
    ).await?;
    Ok(match next {
        Ok(submission) => Next::Send(submission),
        Err(message) => Next::Rejected(message),
    })
}

/// Complete only from the actual physical receipt of this attempt, or close a
/// denied/ambiguous slot as an error. Reopening SUCCESS/ERROR is not possible here.
pub async fn finish<P: RequesterPolicy>(
    tx: &mut Tx<'_>, claim: &Claim, rejection: Option<&str>,
) -> Result<Option<bool>, Error> {
    if !P::allow(tx, claim.requester).await? { return Ok(None); }
    let Some(row) = authority(tx, claim).await? else { return Ok(None) };
    // A terminal receipt outranks a command that the live transport never
    // observed. CLOSE neither reopens nor overwrites a completed provider call.
    recovery::refuse_pending(tx, claim).await?;
    let state = provider::receipt(tx, &claim.slot(), claim.model).await?;
    let (success, text, cost, usage) = match state {
        State::Complete { text, cost, usage } => (true, text, cost, usage),
        State::Failed { cost } => (false, "The standalone Task has no successful provider receipt.".into(), cost, json!({"requests": 1, "cost": cost})),
        State::Paused { cost } => (
            false,
            "The provider stream was stopped for a pause. The original one-call budget does not allow another submission.".into(),
            cost, json!({"requests": 1, "cost": cost}),
        ),
        State::Interrupted { cost } if recovery::was_interrupted(tx, claim).await? => (
            false,
            "The provider stream was stopped locally. The original one-call budget does not allow another submission.".into(),
            cost, json!({"requests": 1, "cost": cost}),
        ),
        State::Running | State::Ambiguous | State::Interrupted { .. } =>
            (false, "The standalone Task provider call cannot safely be replayed.".into(), 0.0, json!({"requests": 1})),
        State::Unsubmitted if rejection.is_some() => (false, rejection.unwrap_or_default().into(), 0.0, json!({})),
        State::Unsubmitted => return Err(violation("standalone Task cannot finish before submission")),
    };
    let result = json!({
        "success": success, "result": text, "cost": cost, "usage": usage,
        "prompt": prompt(row.try_get("objective")?).unwrap_or_default(),
        "metadata": {"task_admission": WORKER, "run_id": claim.run},
    });
    let applied = scheduler_outcome::finish_standalone(
        tx, &claim.task, &claim.lease, claim.requester, result, cost,
    ).await?;
    Ok(applied.then_some(success))
}
