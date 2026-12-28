//! Reconcile explicitly enrolled, source-owned flat text plans.

use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{FromRow, PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::{
    app::{
        dispatch::plan::PlanStep,
        harness::contracts::{AIResult, InferenceError, InferenceRequest},
        llm::store::{InferenceState, InferenceStore},
        work::{
            execution,
            inference::{WorkDriver, WorkStep},
            native_text::LEASE_SECONDS,
        },
    },
    core::params::crypto::Encryption,
};

use super::{
    FrozenProof, HOLD, LaunchError, PlanPublishError, PlanningEvidence, Receipt, Source, WORKER,
    activate,
    advance::{self, LeafOutcome, SynthesisStage},
    finish::{self, ParentSettlement},
    frozen_plan_limits, lock_source,
    progress::{self, VerifiedParked},
    publish_in, settled_plan, synthesis,
    synthesis_input::{SynthesisLeaf, ordered_leaf_text},
};

pub(super) mod closing;
pub(in crate::app::work) mod recovery;

type Tx<'a> = Transaction<'a, Postgres>;

const MARKER: &str = "native_plan_workflow";
const SYNTHESIS_STAGE: &str = "native_plan_synthesis";
const LEASE_REFRESH_SECONDS: i64 = 20;
const BLOCKED_UNSUPPORTED: &str = "Native Work planning cannot recover a blocked text leaf.";

#[derive(FromRow)]
struct Root {
    id: Uuid,
    status: String,
    requester: i32,
    agent_id: i32,
    attempt_count: i32,
    revision: i32,
    cost: f64,
    objective: String,
    last_error: Option<String>,
    paused: bool,
    cancelled: bool,
    lease_token: Option<Uuid>,
    lease_until: Option<DateTime<Utc>>,
    plan: Option<Value>,
    data: Value,
}

#[derive(FromRow)]
struct Attempt {
    id: Uuid,
    lease_token: Uuid,
    number: i32,
    status: String,
    finished_at: Option<DateTime<Utc>>,
    data: Value,
}

impl Attempt {
    fn publication_evidence(&self, root: Uuid) -> Result<PlanningEvidence, PlanPublishError> {
        let run = &self.data["agent_run"];
        if run["work_step"] != "planning"
            || run["work_id"] != json!(root)
            || run["attempt_id"] != json!(self.id)
            || self.lease_token.is_nil()
        {
            return Err(PlanPublishError::Forbidden);
        }
        Ok(PlanningEvidence {
            work_id: root,
            attempt_id: self.id,
            lease_token: self.lease_token,
            run_id: read_uuid(&run["request_run_id"])?,
            inference_id: read_uuid(&run["planning_inference_id"])?,
        })
    }

    fn active(&self, root: &Root) -> bool {
        self.number == root.attempt_count
            && self.status == "CLAIMED"
            && self.finished_at.is_none()
            && root.lease_token == Some(self.lease_token)
            && root.data["_agent_run_identity"] == self.data["agent_run"]
    }
}

fn read_uuid(value: &Value) -> Result<Uuid, PlanPublishError> {
    Uuid::deserialize(value)
        .ok()
        .filter(|id| !id.is_nil())
        .ok_or(PlanPublishError::Forbidden)
}

// Leave space for the ten live scheduler leases before parked publications.
const ROOTS_PER_PASS: usize = 16;
const ROOT_SCOPE: &str =
    "t.data IS NOT NULL AND t.requester_user_id IS NOT NULL AND t.deleted_at IS NULL
     AND t.parent_id IS NULL AND t.goal_id IS NULL
     AND (t.source_work_id IS NULL OR (t.data->'_replacement'->>'state'='confirmed'
       AND EXISTS (SELECT FROM public.conversation_work_links replacement
         WHERE replacement.work_id=t.id AND starts_with(replacement.action_key,'replace:')
         AND t.data->'_replacement'->>'action_key'=replacement.action_key)))";

#[derive(Default)]
pub(in crate::app::work) struct PlanCursor {
    after: Option<Uuid>,
    revisit: bool,
}

/// Each pass commits one transition per root. Publication, activation,
/// synthesis reservation and synthesis execution can all survive a restart.
pub(in crate::app::work) async fn reconcile_native_plans(
    pool: &PgPool,
    store: &InferenceStore,
    encryption: Option<&Encryption>,
    sleeping_leases: &[Uuid],
    cursor: &mut PlanCursor,
) -> Result<(bool, Vec<Uuid>), PlanPublishError> {
    let roots: Vec<(Uuid, bool)> = sqlx::query_as(&format!(
        "SELECT t.id,t.lease_token IS NULL AS parked FROM public.work t
         WHERE t.lease_owner=$1 AND {ROOT_SCOPE}
           AND (t.lease_token IS NOT NULL OR $5::uuid IS NULL OR t.id>$5)
           AND (t.lease_token IS NULL OR t.cancel_requested OR t.paused
                OR t.lease_token<>ALL($4::uuid[]))
           AND EXISTS (SELECT FROM public.work_attempts p WHERE p.work_id=t.id
                       AND p.phase='PLAN' AND p.worker_id=$1 AND p.data->$2='true'::jsonb
                       AND p.data#>>'{{agent_run,work_step}}'='planning')
           AND ((t.lease_token IS NOT NULL AND
                 (t.status='PLAN' OR (t.status='ERROR' AND t.cancel_requested)))
                OR (t.status='PLAN' AND t.paused AND NOT t.cancel_requested
                    AND t.data->'pause_reasons'=$3
                    AND (CASE WHEN jsonb_typeof(t.plan->'steps')='array'
                              THEN t.plan->'cursor'=to_jsonb(jsonb_array_length(t.plan->'steps'))
                              ELSE false END OR EXISTS (
                             SELECT FROM public.work child WHERE child.parent_id=t.id
                               AND child.data->'plan_step'=t.plan->'cursor'
                               AND child.deleted_at IS NULL
                               AND ((child.status='DISPATCH' AND child.paused AND child.lease_token IS NULL)
                                 OR (child.status IN ('SUCCESS','ERROR') AND child.lease_token IS NULL)))))
                OR (t.status='ERROR' AND t.plan IS NOT NULL AND t.lease_token IS NULL
                    AND EXISTS (
                        SELECT FROM public.work child WHERE child.parent_id=t.id
                          AND child.lease_owner=$1 AND child.deleted_at IS NULL
                          AND child.status='DISPATCH' AND child.paused AND child.lease_token IS NULL)))
         ORDER BY parked,(t.lease_expires_at>statement_timestamp()) DESC NULLS LAST,
                  t.lease_expires_at NULLS LAST,t.id LIMIT $6",
    ))
    .bind(WORKER)
    .bind(MARKER)
    .bind(json!([HOLD]))
    .bind(sleeping_leases)
    .bind(cursor.after)
    .bind((ROOTS_PER_PASS + 1) as i64)
    .fetch_all(pool)
    .await?;
    let more = roots.len() > ROOTS_PER_PASS;
    let mut skipped = Vec::new();
    let mut after = None;
    for (root, parked) in roots.into_iter().take(ROOTS_PER_PASS) {
        if parked {
            after = Some(root);
        }
        match reconcile_one(pool, store, encryption, root).await {
            Ok(true) => {}
            Ok(false) => skipped.push(root),
            Err(error) => match error {
                PlanPublishError::Forbidden => {
                    tracing::debug!(work_id=%root, "Native plan source no longer permits reconciliation");
                }
                PlanPublishError::Conflict
                | PlanPublishError::Launch(
                    super::LaunchError::Conflict
                    | super::LaunchError::Inference(InferenceError::BudgetExhausted),
                ) => {
                    tracing::debug!(work_id=%root, "Native plan transition is not ready");
                }
                PlanPublishError::Database(_) | PlanPublishError::Launch(LaunchError::Storage(_)) => {
                    skipped.push(root);
                    tracing::warn!(work_id=%root, "Native plan transaction failed");
                }
                _ => tracing::warn!(work_id=%root, "Could not reconcile a native plan"),
            },
        }
    }
    // A row skipped on an earlier page must be retried after wrapping,
    // even if the last page itself had no contention.
    let revisit = cursor.revisit || !skipped.is_empty();
    cursor.revisit = more && revisit;
    cursor.after = if more { after } else { None };
    Ok((more || revisit, skipped))
}

async fn reconcile_one(
    pool: &PgPool,
    store: &InferenceStore,
    encryption: Option<&Encryption>,
    root_id: Uuid,
) -> Result<bool, PlanPublishError> {
    let mut tx = pool.begin().await?;
    let Some(root) = lock_root(&mut tx, root_id).await? else {
        return Ok(false);
    };
    let original = lock_original(&mut tx, root.id).await?;
    let evidence = original.publication_evidence(root.id)?;
    if root.lease_token.is_some() {
        if root.plan.is_none() {
            reconcile_planning(&mut tx, store, &root, &original, evidence).await?;
        } else if root.data["_agent_run_identity"]["work_step"] == "planning_recovery" {
            recovery::reconcile(&mut tx, store, &root, &original, evidence).await?;
        } else {
            let stage = synthesis_stage(&original, evidence)?;
            reconcile_synthesis(&mut tx, store, &root, stage).await?;
        }
    } else if root.status == "PLAN" {
        if super::super::process_origin::plan_waiting(&mut tx, root.id).await? {
            return Ok(false);
        }
        reconcile_parked(&mut tx, store, &root, &original, evidence, encryption).await?;
    } else {
        close_cancelled_suffix(&mut tx, &root, &original, evidence).await?;
    }
    tx.commit().await?;
    Ok(true)
}

async fn lock_root(tx: &mut Tx<'_>, root: Uuid) -> Result<Option<Root>, PlanPublishError> {
    Ok(sqlx::query_as(&format!(
        "SELECT t.id,t.status::text,t.requester_user_id AS requester,t.agent_id,t.attempt_count,
                t.revision,t.cost,COALESCE(t.objective,'') AS objective,t.last_error,t.paused,
                t.cancel_requested AS cancelled,t.lease_token,t.lease_expires_at AS lease_until,
                t.plan,t.data
         FROM public.work t WHERE t.id=$1 AND t.lease_owner=$2 AND {ROOT_SCOPE}
           AND (t.status='PLAN' OR (t.status='ERROR' AND
                (t.cancel_requested AND t.lease_token IS NOT NULL OR t.plan IS NOT NULL AND t.lease_token IS NULL)))
         FOR UPDATE SKIP LOCKED",
    ))
    .bind(root)
    .bind(WORKER)
    .fetch_optional(&mut **tx)
    .await?)
}

async fn lock_original(tx: &mut Tx<'_>, root: Uuid) -> Result<Attempt, PlanPublishError> {
    let attempts: Vec<Attempt> = sqlx::query_as(
        "SELECT id,lease_token,attempt_number AS number,status,finished_at,data
         FROM public.work_attempts WHERE work_id=$1 AND worker_id=$2 AND phase='PLAN'
           AND data->$3='true'::jsonb AND data#>>'{agent_run,work_step}'='planning'
           AND NOT (data ? 'native_planner_question')
         ORDER BY attempt_number LIMIT 2 FOR UPDATE",
    )
    .bind(root)
    .bind(WORKER)
    .bind(MARKER)
    .fetch_all(&mut **tx)
    .await?;
    let [attempt]: [Attempt; 1] = attempts
        .try_into()
        .map_err(|_| PlanPublishError::Forbidden)?;
    Ok(attempt)
}

async fn lock_current(
    tx: &mut Tx<'_>,
    root: &Root,
    stage: &SynthesisStage,
) -> Result<Attempt, PlanPublishError> {
    let attempt: Attempt = sqlx::query_as(
        "SELECT id,lease_token,attempt_number AS number,status,finished_at,data
         FROM public.work_attempts WHERE id=$1 AND work_id=$2 AND phase='PLAN' AND worker_id=$3
           AND lease_token=$4 AND data->$5=$6::jsonb
         FOR UPDATE",
    )
    .bind(stage.attempt_id)
    .bind(root.id)
    .bind(WORKER)
    .bind(stage.lease_token)
    .bind(SYNTHESIS_STAGE)
    .bind(sqlx::types::Json(stage))
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(PlanPublishError::Forbidden)?;
    if !attempt.active(root) {
        return Err(PlanPublishError::Forbidden);
    }
    Ok(attempt)
}

fn synthesis_stage(
    original: &Attempt,
    evidence: PlanningEvidence,
) -> Result<SynthesisStage, PlanPublishError> {
    let stage = SynthesisStage::deserialize(&original.data[SYNTHESIS_STAGE])
        .map_err(|_| PlanPublishError::Conflict)?;
    if stage.publication != evidence
        || original.status != "SUCCESS"
        || original.finished_at.is_none()
    {
        return Err(PlanPublishError::Forbidden);
    }
    Ok(stage)
}

async fn refresh_lease(
    tx: &mut Tx<'_>,
    root: &Root,
    attempt: &Attempt,
) -> Result<Option<DateTime<Utc>>, PlanPublishError> {
    let expiry = root.lease_until.ok_or(PlanPublishError::Forbidden)?;
    if root.cancelled || root.status != "PLAN" || root.paused {
        return Ok(None);
    }
    let now: DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(&mut **tx)
        .await?;
    if expiry <= now {
        return Ok(None);
    }
    if (expiry - now).num_seconds() > LEASE_REFRESH_SECONDS {
        return Ok(Some(expiry));
    }
    Ok(sqlx::query_scalar(
        "UPDATE public.work SET lease_expires_at=clock_timestamp()+make_interval(secs=>$5::integer)
         WHERE id=$1 AND lease_token=$2 AND lease_owner=$3 AND attempt_count=$4
           AND status='PLAN' AND NOT paused AND NOT cancel_requested AND deleted_at IS NULL
           AND lease_expires_at>clock_timestamp()
         RETURNING lease_expires_at",
    )
    .bind(root.id)
    .bind(attempt.lease_token)
    .bind(WORKER)
    .bind(attempt.number)
    .bind(LEASE_SECONDS)
    .fetch_optional(&mut **tx)
    .await?)
}

async fn reconcile_planning(
    tx: &mut Tx<'_>,
    store: &InferenceStore,
    root: &Root,
    attempt: &Attempt,
    evidence: PlanningEvidence,
) -> Result<(), PlanPublishError> {
    if !attempt.active(root) {
        return Err(PlanPublishError::Forbidden);
    }
    let expiry = refresh_lease(tx, root, attempt).await?;
    let terminal = phase_terminal(
        store,
        tx,
        root,
        attempt,
        evidence,
        WorkStep::Planning,
        expiry,
    )
    .await?;
    let Some(expiry) = expiry else {
        let cost = if terminal.is_some() {
            store.read_in(tx, evidence.inference_id).await?.cost
        } else {
            0.0
        };
        return fail_active(
            tx,
            root,
            attempt,
            cost,
            "The native Work planning lease expired.",
        )
        .await;
    };
    let Some((state, result)) = terminal else {
        return Ok(());
    };
    execution::record_outcome(store, tx, evidence.inference_id, evidence.lease_token)
        .await?
        .ok_or(PlanPublishError::Conflict)?;
    if state != InferenceState::Completed || !result.success {
        let error = result
            .metadata
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("Native Work planning did not complete.");
        let cost = store.read_in(tx, evidence.inference_id).await?.cost;
        return fail_active(tx, root, attempt, cost, error).await;
    }
    let source = lock_source(tx, evidence).await?;
    if let Some(output) = result.structured_output.as_ref()
        && output["clarification_questions"]
            .as_array()
            .is_some_and(|q| !q.is_empty())
        && source.attempt_data.get("native_chat_work_link").is_some()
        && source.data.get("clarifications").is_none()
        && valid_cost(root.cost + result.cost)
    {
        let mut savepoint = sqlx::Acquire::begin(&mut *tx).await?;
        match crate::app::work::native_text::ask_plan_question(
            &mut savepoint,
            root.id,
            attempt.id,
            attempt.lease_token,
            output,
            result.cost,
        )
        .await
        {
            Ok(()) => {
                savepoint.commit().await?;
                return Ok(());
            }
            Err(InferenceError::Storage) => return Err(InferenceError::Storage.into()),
            Err(_) => savepoint.rollback().await?,
        }
    }
    match settled_plan(store, tx, evidence, &source, Some(expiry)).await {
        Ok(_) => {
            publish_in(store, tx, evidence).await?;
            Ok(())
        }
        Err(PlanPublishError::Unsupported) => {
            let cost = store.read_in(tx, evidence.inference_id).await?.cost;
            fail_active(
                tx,
                root,
                attempt,
                cost,
                "Native Work planning requires text leaves within its admitted limit.",
            )
            .await
        }
        Err(error) => Err(error),
    }
}

async fn reconcile_parked(
    tx: &mut Tx<'_>,
    store: &InferenceStore,
    root: &Root,
    original: &Attempt,
    evidence: PlanningEvidence,
    encryption: Option<&Encryption>,
) -> Result<(), PlanPublishError> {
    if root.status != "PLAN"
        || root.cancelled
        || !root.paused
        || root.lease_until.is_some()
        || root.data["pause_reasons"] != json!([HOLD])
        || original.status != "SUCCESS"
        || original.finished_at.is_none()
    {
        return Err(PlanPublishError::Forbidden);
    }
    if !original.data[SYNTHESIS_STAGE].is_null() {
        let stage = synthesis_stage(original, evidence)?;
        match synthesis::start_synthesis_in(store, tx, &stage, encryption).await {
            Ok(_) => {}
            Err(PlanPublishError::Launch(
                LaunchError::Unsupported
                | LaunchError::InvalidInput
                | LaunchError::Inference(
                    InferenceError::InvalidRequest(_)
                    | InferenceError::ModelNotFound
                    | InferenceError::MissingModel(_)
                    | InferenceError::ConnectionDenied
                    | InferenceError::Unavailable(_),
                ),
            )) => {
                finish::fallback_before_synthesis_in(store, tx, &stage).await?;
            }
            Err(error) => return Err(error),
        }
        return Ok(());
    }
    let parked = progress::verified_parked_in(store, tx, evidence).await?;
    let count = parked.publication.children.len();
    let discovery = super::collection::publish(store, tx, &parked).await?;
    if matches!(discovery, super::collection::Discovery::Published) {
        return Ok(());
    }
    let invalid_inventory = matches!(discovery, super::collection::Discovery::Rejected);
    if parked.cursor == count {
        advance::reserve_synthesis_in(store, tx, evidence).await?;
    } else if !closing::reconcile(tx, store, root, &parked, invalid_inventory).await? {
        let advanced = if !parked.closing.is_empty() {
            false
        } else if count == 1 {
            advance::reserve_synthesis_in(store, tx, evidence)
                .await?
                .is_some()
        } else {
            progress::advance_in(store, tx, &parked).await?
        };
        if !advanced {
            activate::reserve_verified_in(store, tx, &parked, encryption).await?;
        }
    }

    Ok(())
}

fn skipped_after_failure(language: &str, default_language: &str, label: &str) -> String {
    match (language, default_language) {
        ("fr", _) | ("zh", "fr") => format!(
            "IGNORÉE : cette étape n'a pas été exécutée, car l'étape précédente « {label} » a échoué ou signalé un blocage."
        ),
        ("zh", "zh") => "planner.skipped_after_failure".into(),
        _ => format!(
            "SKIPPED: this step was not executed because the previous step \"{label}\" failed or reported a blocker."
        ),
    }
}

/// A stopped parent has no authority to activate children. Close only
/// held members of its own sealed publication, including a queued retry. An already claimed leaf is
/// fenced by its parent proof and closes through its existing attempt.
async fn close_cancelled_suffix(
    tx: &mut Tx<'_>,
    root: &Root,
    original: &Attempt,
    evidence: PlanningEvidence,
) -> Result<(), PlanPublishError> {
    let publication = Receipt::deserialize(&original.data["native_plan_publication"])
        .map_err(|_| PlanPublishError::Conflict)?;
    let plan = root.plan.as_ref().ok_or(PlanPublishError::Conflict)?;
    let cursor = progress::cursor(plan)?;
    let limits = frozen_plan_limits(&original.data["agent_run"])?;
    if original.status != "SUCCESS"
        || original.finished_at.is_none()
        || publication.evidence != evidence
        || publication.schema_version != super::RECEIPT_VERSION
        || !publication.bounded(limits)
        || !progress::matches_current(
            &original.data["native_plan_progress"],
            evidence,
            &publication.children,
            cursor,
        )
    {
        return Err(PlanPublishError::Conflict);
    }
    let reason = root
        .last_error
        .as_deref()
        .ok_or(PlanPublishError::Conflict)?;
    // Cleanup can purge a completed prefix once the root is terminal. Exact
    // held members of the sealed suffix are sufficient here.
    for (ordinal, id) in publication
        .children
        .iter()
        .copied()
        .enumerate()
        .skip(cursor)
    {
        close_held_leaf(tx, root, id, ordinal, reason, None, None).await?;
    }
    Ok(())
}

async fn close_held_leaf(
    tx: &mut Tx<'_>,
    root: &Root,
    child: Uuid,
    ordinal: usize,
    diagnostic: &str,
    failed: Option<Uuid>,
    expected: Option<&PlanStep>,
) -> Result<bool, PlanPublishError> {
    let objective: Option<String> = sqlx::query_scalar(
        "SELECT objective FROM public.work t WHERE t.id=$1 AND t.parent_id=$2
           AND t.requester_user_id=$3 AND t.agent_id=$4 AND t.lease_owner=$5
           AND t.data->'plan_step'=$6 AND t.data->'execution_scope'=$7 AND t.data->'language'=$8
           AND t.data @> '{\"plan_depth\":1,\"pause_reasons\":[\"plan\"]}'::jsonb
            AND ($9::text IS NULL OR (t.data->'artifact_policy'=$13 AND t.data->'delivery_policy'=$14
                AND coalesce(t.data->'target_refs','[]'::jsonb)=$15))
           AND t.data->>'_original_demand'=t.objective AND t.effort IN ('standard','high') AND t.data->>'organization' IN ('direct','tracked')
           AND ($9::text IS NULL OR (t.label=$9 AND t.objective=$10 AND t.data->'organization'=$11 AND t.effort=$12))
           AND t.status='DISPATCH' AND t.paused AND NOT t.cancel_requested AND t.deleted_at IS NULL
           AND t.lease_token IS NULL AND t.lease_expires_at IS NULL
           AND t.next_attempt_at IS NULL AND t.execution_result IS NULL
           AND ((t.attempt_count=0 AND t.cost=0
                AND NOT EXISTS (SELECT FROM public.work_attempts a WHERE a.work_id=t.id))
             OR ($9::text IS NULL AND t.attempt_count>0 AND EXISTS (
               SELECT FROM public.work_attempts p JOIN public.work_attempts a ON a.work_id=t.id
               CROSS JOIN LATERAL jsonb_array_elements(p.data->'native_plan_retries') AS retries(event)
               WHERE p.work_id=$2 AND p.worker_id=$5 AND p.phase='PLAN' AND p.status='SUCCESS'
                 AND event->'attempt_id'=to_jsonb(a.id) AND event->'work_id'=to_jsonb(t.id)
                 AND event->'ordinal'=$6 AND event->'cost'=to_jsonb(t.cost)
                 AND a.attempt_number=t.attempt_count AND a.worker_id=$5
                 AND a.status IN ('SUCCESS','ERROR') AND a.finished_at IS NOT NULL)
               AND NOT EXISTS (SELECT FROM public.work_attempts a WHERE a.work_id=t.id
                   AND (a.attempt_number>t.attempt_count OR a.finished_at IS NULL))))
           AND NOT EXISTS (SELECT FROM public.work_amendments m WHERE m.work_id=t.id)
         FOR UPDATE",
    )
    .bind(child)
    .bind(root.id)
    .bind(root.requester)
    .bind(root.agent_id)
    .bind(WORKER)
    .bind(json!(ordinal))
    .bind(&root.data["execution_scope"])
    .bind(&root.data["language"])
    .bind(expected.map(|step| step.label.as_str()))
    .bind(expected.map(|step| step.objective.as_str()))
    .bind(expected.map(|step|json!(step.organization)))
    .bind(expected.map(|step|crate::app::work::native_text::effort_code(step.effort)))
    .bind(expected.map(|step|json!(step.artifact_policy)))
    .bind(expected.map(|step|json!(step.delivery_policy)))
    .bind(expected.map(|step|json!(step.target_refs)))
    .fetch_optional(&mut **tx)
    .await?;
    let Some(objective) = objective else {
        return Ok(false);
    };
    let mut skipped = json!({"plan_skipped":true});
    if let Some(after) = failed {
        skipped["plan_skipped_after_work_id"] = json!(after);
    }
    sqlx::query(
        "UPDATE public.work SET status='ERROR',paused=false,feedback=$2,execution_result=$3,
             data=(data-'pause_reasons')||$4::jsonb,updated_at=clock_timestamp(),revision=revision+1
         WHERE id=$1",
    )
    .bind(child)
    .bind(diagnostic)
    .bind(failure(&objective, diagnostic, 0.0, json!({})))
    .bind(skipped)
    .execute(&mut **tx)
    .await?;
    Ok(true)
}

/// The leaf owner can close a cancelled or expired attempt without publishing a
/// model result. Propagate its scheduler diagnostic and already booked cost.
async fn closed_leaf_without_result(
    tx: &mut Tx<'_>,
    source: &Source,
    publication: &Receipt,
    expected_leaf: &PlanStep,
    cursor: usize,
) -> Result<Option<(Uuid, String, f64)>, PlanPublishError> {
    let leaf_id = publication
        .children
        .get(cursor)
        .ok_or(PlanPublishError::Conflict)?;
    let mut parent_proof = json!(publication.evidence);
    parent_proof["plan_step"] = json!(cursor);
    let admission = super::retry::admission(source, publication, cursor)?;
    parent_proof["parent_revision"] = json!(admission.revision);
    Ok(sqlx::query_as(
        "SELECT a.id,COALESCE(t.last_error,a.error),t.cost
         FROM public.work t JOIN public.work_attempts a ON a.work_id=t.id
         WHERE t.id=$1 AND t.parent_id=$2 AND t.requester_user_id=$3 AND t.agent_id=$4
           AND t.data->'execution_scope'=$5 AND t.data->'language'=$6
           AND t.data->'plan_step'=$11::jsonb AND t.data->>'_original_demand'=$7
           AND t.objective=$7 AND t.label=$8 AND t.lease_owner=$9
           AND t.status='ERROR' AND t.execution_result IS NULL AND t.cost=a.cost+$13::double precision
           AND t.lease_token IS NULL AND t.lease_expires_at IS NULL AND t.next_attempt_at IS NULL
           AND NOT t.cancel_requested AND t.deleted_at IS NULL
           AND t.attempt_count=$12 AND a.attempt_number=t.attempt_count AND a.phase='DISPATCH'
           AND a.worker_id=$9 AND a.status IN ('ERROR','CANCELLED') AND a.finished_at IS NOT NULL
           AND a.retryable IS FALSE AND a.data->'native_plan_parent'=$10
           AND a.data#>>'{native_text,claim,attempt_id}'=a.id::text
           AND a.data#>>'{native_text,claim,work_id}'=t.id::text
           AND a.data#>>'{native_text,claim,driver}'='internal'
           AND NOT EXISTS (SELECT FROM public.work_attempts newer WHERE newer.work_id=t.id
                           AND newer.attempt_number>a.attempt_number)
           AND COALESCE(t.last_error,a.error) IS NOT NULL
         FOR UPDATE OF a",
    )
    .bind(leaf_id)
    .bind(publication.evidence.work_id)
    .bind(source.requester)
    .bind(source.agent_id)
    .bind(&source.data["execution_scope"])
    .bind(&source.data["language"])
    .bind(&expected_leaf.objective)
    .bind(&expected_leaf.label)
    .bind(WORKER)
    .bind(parent_proof)
    .bind(json!(cursor))
    .bind(admission.number)
    .bind(admission.base)
    .fetch_optional(&mut **tx)
    .await?)
}

async fn reconcile_synthesis(
    tx: &mut Tx<'_>,
    store: &InferenceStore,
    root: &Root,
    stage: SynthesisStage,
) -> Result<(), PlanPublishError> {
    let attempt = lock_current(tx, root, &stage).await?;
    let expiry = refresh_lease(tx, root, &attempt).await?;
    let evidence = PlanningEvidence {
        work_id: root.id,
        attempt_id: stage.attempt_id,
        run_id: stage.run_id,
        lease_token: stage.lease_token,
        inference_id: stage.inference_id,
    };
    let terminal = phase_terminal(
        store,
        tx,
        root,
        &attempt,
        evidence,
        WorkStep::Synthesis,
        expiry,
    )
    .await?;
    if expiry.is_none() {
        let cost = stage.child_cost() + terminal.map_or(0.0, |(_, result)| result.cost);
        return fail_active(
            tx,
            root,
            &attempt,
            cost,
            "The native Work synthesis lease expired.",
        )
        .await;
    }
    if terminal.is_none() {
        return Ok(());
    }
    match finish::finish_parent_in(store, tx, &stage).await? {
        ParentSettlement::Pending | ParentSettlement::Completed => Ok(()),
        ParentSettlement::Interrupted => {
            let cost = stage.child_cost() + terminal.map_or(0.0, |(_, result)| result.cost);
            fail_active(
                tx,
                root,
                &attempt,
                cost,
                "Native Work synthesis was interrupted.",
            )
            .await
        }
    }
}

/// Recover only server-bound evidence. An expired or revoked phase can account
/// for a receipt but can never publish work, advance a cursor or start a model.
async fn phase_terminal(
    store: &InferenceStore,
    tx: &mut Tx<'_>,
    root: &Root,
    attempt: &Attempt,
    evidence: PlanningEvidence,
    step: WorkStep,
    live_expiry: Option<DateTime<Utc>>,
) -> Result<Option<(InferenceState, AIResult)>, PlanPublishError> {
    let cutoff = live_expiry
        .or(root.lease_until)
        .ok_or(PlanPublishError::Forbidden)?;
    let Some((request, authority, state, result)) = store
        .terminal_before_in(tx, evidence.inference_id, cutoff)
        .await?
    else {
        return Ok(None);
    };
    let proof = FrozenProof::deserialize(authority.origin_claim.as_ref().unwrap_or(&Value::Null))
        .map_err(|_| PlanPublishError::Forbidden)?;
    let request =
        InferenceRequest::deserialize(request).map_err(|_| PlanPublishError::Forbidden)?;
    let identity = &attempt.data["agent_run"];
    if proof.step != identity["work_step"].as_str().unwrap_or_default()
        || proof.inference_id != evidence.inference_id
        || proof.lease_token != evidence.lease_token
        || proof.claim.work_id != root.id
        || proof.claim.attempt_id != attempt.id
        || proof.claim.run_id != evidence.run_id
        || proof.claim.agent_id != root.agent_id
        || proof.claim.driver != WorkDriver::Internal
        || identity["model_id"] != json!(proof.claim.model_id)
        || identity["model_code"] != proof.claim.model_code
        || identity["request_run_id"] != json!(proof.claim.run_id)
        || authority.requester_user_id != Some(root.requester)
        || authority.source_kind.as_deref() != Some("work")
        || authority.source_id.as_deref() != Some(root.id.to_string().as_str())
        || authority.authenticated_direct
        || authority.manual_driver
        || authority.messenger_origin
        || !proof.claim.permits_step(&request, step)
        || !result.cost.is_finite()
        || result.cost < 0.0
    {
        return Err(PlanPublishError::Forbidden);
    }
    Ok(Some((state, result)))
}

async fn fail_active(
    tx: &mut Tx<'_>,
    root: &Root,
    attempt: &Attempt,
    attempt_cost: f64,
    reason: &str,
) -> Result<(), PlanPublishError> {
    let total = root.cost + attempt_cost;
    if !valid_cost(attempt_cost) || !valid_cost(root.cost) || !valid_cost(total) {
        return Err(PlanPublishError::Forbidden);
    }
    let status = if root.cancelled { "CANCELLED" } else { "ERROR" };
    let output = failure(&root.objective, reason, attempt_cost, json!({}));
    let updated = sqlx::query(
        "UPDATE public.work SET status='ERROR',cost=$5,
             last_error=CASE WHEN cancel_requested THEN last_error ELSE $6 END,
             feedback=CASE WHEN cancel_requested THEN feedback ELSE $6 END,
             execution_result=CASE WHEN cancel_requested THEN execution_result ELSE $7 END,
             paused=false,cancel_requested=false,next_attempt_at=NULL,
             lease_token=NULL,lease_expires_at=NULL,data=data-'_agent_run_identity'-'pause_reasons',
             updated_at=clock_timestamp(),revision=revision+1
         WHERE id=$1 AND lease_token=$2 AND lease_owner=$3 AND revision=$4
           AND attempt_count=$8 AND deleted_at IS NULL",
    )
    .bind(root.id)
    .bind(attempt.lease_token)
    .bind(WORKER)
    .bind(root.revision)
    .bind(total)
    .bind(reason)
    .bind(output)
    .bind(attempt.number)
    .execute(&mut **tx)
    .await?;
    if updated.rows_affected() != 1 {
        return Err(PlanPublishError::Conflict);
    }
    let closed = sqlx::query(
        "UPDATE public.work_attempts a SET status=$5,cost=$6,
             error=CASE WHEN $5='CANCELLED' THEN t.last_error ELSE $7 END,
             retryable=false,finished_at=clock_timestamp()
         FROM public.work t WHERE t.id=$1 AND a.work_id=t.id AND a.id=$2
           AND a.lease_token=$3 AND a.worker_id=$4 AND a.status='CLAIMED'
           AND a.phase='PLAN' AND a.finished_at IS NULL",
    )
    .bind(root.id)
    .bind(attempt.id)
    .bind(attempt.lease_token)
    .bind(WORKER)
    .bind(status)
    .bind(attempt_cost)
    .bind(reason)
    .execute(&mut **tx)
    .await?;
    if closed.rows_affected() != 1 {
        return Err(PlanPublishError::Conflict);
    }
    crate::app::work::control::publish(tx, root.id).await?;
    Ok(())
}

fn valid_cost(cost: f64) -> bool {
    cost.is_finite() && cost >= 0.0
}

pub(in crate::app::work) fn failure(
    objective: &str,
    result: &str,
    cost: f64,
    metadata: Value,
) -> Value {
    json!({
        "schema_version":"galaris.execution-result/v1",
        "prompt":objective,
        "system_prompt":"",
        "messages":[],
        "execution_time":0,
        "result":result,
        "structured_output":null,
        "cost":cost,
        "usage":{},
        "tools_used":[],
        "success":false,
        "metadata":metadata,
        "failure":null,
        "disposition":"completed",
        "authorization_requests":[],
    })
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::core::{database, settings::Settings};

    pub(in crate::app::work::native_plan) async fn check_terminal_suffix_after_purge(
        tx: &mut Tx<'_>,
        root: Uuid,
        completed: Uuid,
        held: Uuid,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "UPDATE public.work SET status='ERROR',paused=false,revision=revision+1,
                 last_error='Synthetic operator stop',feedback='Synthetic operator stop',
                 data=data-'pause_reasons' WHERE id=$1",
        )
        .bind(root)
        .execute(&mut **tx)
        .await?;
        sqlx::query(
            "UPDATE public.work_attempts SET data=data||'{\"native_plan_workflow\":true}'::jsonb
             WHERE work_id=$1 AND phase='PLAN'",
        )
        .bind(root)
        .execute(&mut **tx)
        .await?;
        sqlx::query("DELETE FROM public.work WHERE id=$1 AND status='SUCCESS'")
            .bind(completed)
            .execute(&mut **tx)
            .await?;
        let work = lock_root(tx, root)
            .await
            .expect("lock terminal root")
            .unwrap();
        let original = lock_original(tx, root).await.expect("archived publication");
        let evidence = original
            .publication_evidence(root)
            .expect("exact planning evidence");
        close_cancelled_suffix(tx, &work, &original, evidence)
            .await
            .expect("close exact held child without the purged completed sibling");
        let skipped = sqlx::query_scalar::<_, bool>(
            "SELECT status='ERROR' AND NOT paused AND attempt_count=0
                    AND data->'plan_skipped'='true'::jsonb
                    AND execution_result->>'result'='Synthetic operator stop'
             FROM public.work WHERE id=$1",
        )
        .bind(held)
        .fetch_one(&mut **tx)
        .await?;
        assert!(skipped);
        Ok(())
    }

    #[tokio::test]
    #[ignore = "requires the synchronized disposable Rust integration database"]
    async fn postgres_work_native_plan_closes_only_marked_cancelled_or_expired_attempts()
    -> Result<(), Box<dyn std::error::Error>> {
        let settings = Settings::from_env()?;
        assert_eq!(settings.app_env, "test");
        assert_eq!(settings.database.name, "rust_test");
        let pool = database::pool(&settings.database);
        let store = InferenceStore::new(pool.clone());
        let mut tx = pool.begin().await?;
        let code = format!("plan-close-{}", Uuid::new_v4().simple());
        let user: i32 = sqlx::query_scalar(
            "INSERT INTO public.users (email,hashed_password,is_active)
             VALUES($1,'synthetic',true) RETURNING id",
        )
        .bind(format!("{code}@example.invalid"))
        .fetch_one(&mut *tx)
        .await?;
        let title: i32 = sqlx::query_scalar(
            "INSERT INTO public.titles (label,gender) VALUES('Synthetic','F') RETURNING id",
        )
        .fetch_one(&mut *tx)
        .await?;
        let agent: i32 = sqlx::query_scalar(
            "INSERT INTO public.agents (code,user_id,title_id,first_name,last_name)
             VALUES($1,$2,$3,'Synthetic','Agent') RETURNING id",
        )
        .bind(&code)
        .bind(user)
        .bind(title)
        .fetch_one(&mut *tx)
        .await?;
        let mut work = Vec::new();
        for (enrolled, scheduler_status, cancelled) in [
            (true, "PLAN", false),
            (true, "ERROR", true),
            (false, "PLAN", false),
        ] {
            let id = Uuid::new_v4();
            let attempt = Uuid::new_v4();
            let lease = Uuid::new_v4();
            let identity = json!({
                "work_id":id,"attempt_id":attempt,"work_step":"planning",
                "request_run_id":Uuid::new_v4(),"planning_inference_id":Uuid::new_v4(),
            });
            let error = cancelled.then_some("Synthetic cancellation");
            sqlx::query(
                "INSERT INTO public.work
                    (id,label,status,effort,ai,agent_id,requester_user_id,attempt_count,lease_owner,
                     lease_token,lease_expires_at,cost,cancel_requested,last_error,feedback,data)
                 VALUES($1,'Synthetic plan',$2::workstatus,'high',false,$3,$4,1,$5,$6,
                        clock_timestamp()-interval '1 second',0.125,$7,$8,$8,$9)",
            )
            .bind(id)
            .bind(scheduler_status)
            .bind(agent)
            .bind(user)
            .bind(WORKER)
            .bind(lease)
            .bind(cancelled)
            .bind(error)
            .bind(json!({"_agent_run_identity":identity}))
            .execute(&mut *tx)
            .await?;
            sqlx::query(
                "INSERT INTO public.work_attempts
                    (id,work_id,attempt_number,phase,status,worker_id,lease_token,data)
                 VALUES($1,$2,1,'PLAN','CLAIMED',$3,$4,$5)",
            )
            .bind(attempt)
            .bind(id)
            .bind(WORKER)
            .bind(lease)
            .bind(json!({"agent_run":identity, "native_plan_workflow":enrolled}))
            .execute(&mut *tx)
            .await?;
            work.push((id, enrolled, cancelled));
        }
        // A restart can discover more unleased publications than the
        // scheduler's concurrency limit. Hold all of them like a budget
        // reader, including the final partial page.
        let parked = (0..=ROOTS_PER_PASS).map(|_| Uuid::new_v4()).collect::<Vec<_>>();
        sqlx::query(
            "WITH roots AS (
               INSERT INTO public.work
                   (id,label,status,effort,ai,cost,agent_id,requester_user_id,attempt_count,
                    lease_owner,paused,plan,data)
               SELECT id,'Synthetic parked plan','PLAN','high',false,0,$2,$3,1,$4,true,
                      jsonb_build_object('steps','[]'::jsonb,'cursor',0),$5::jsonb
               FROM unnest($1::uuid[]) AS id RETURNING id
             )
             INSERT INTO public.work_attempts
                 (id,work_id,attempt_number,phase,status,worker_id,lease_token,data,finished_at)
             SELECT gen_random_uuid(),id,1,'PLAN','SUCCESS',$4,gen_random_uuid(),$6::jsonb,
                    clock_timestamp() FROM roots",
        )
        .bind(&parked)
        .bind(agent)
        .bind(user)
        .bind(WORKER)
        .bind(json!({"pause_reasons":[HOLD]}))
        .bind(json!({"native_plan_workflow":true,"agent_run":{"work_step":"planning"}}))
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;

        let mut left_cursor = PlanCursor::default();
        let mut right_cursor = PlanCursor::default();
        let mut reader = pool.begin().await?;
        sqlx::query("SELECT id FROM public.work WHERE id=$1 OR id=ANY($2) FOR SHARE")
            .bind(work[0].0)
            .bind(&parked)
            .execute(&mut *reader)
            .await?;
        let (retry, mut skipped) = reconcile_native_plans(
            &pool, &store, None, &[], &mut left_cursor,
        ).await.expect("contention schedules another pass");
        assert!(retry && skipped.contains(&work[0].0));
        assert!(parked.iter().any(|id| !skipped.contains(id)));
        let (retry, last) = reconcile_native_plans(
            &pool, &store, None, &[], &mut left_cursor,
        ).await.expect("resume the interrupted page");
        assert!(retry);
        skipped.extend(last);
        assert!(parked.iter().all(|id| skipped.contains(id)));
        sqlx::query("DELETE FROM public.work_attempts WHERE work_id=ANY($1)")
            .bind(&parked).execute(&mut *reader).await?;
        sqlx::query("DELETE FROM public.work WHERE id=ANY($1)")
            .bind(&parked).execute(&mut *reader).await?;
        reader.commit().await?;
        for _ in 0..2 {
            let (left, right) = tokio::join!(
                reconcile_native_plans(&pool, &store, None, &[], &mut left_cursor),
                reconcile_native_plans(&pool, &store, None, &[], &mut right_cursor),
            );
            left.expect("reconcile marked plans");
            right.expect("replay reconciliation");
        }
        for (id, enrolled, cancelled) in work {
            let (status, error, has_lease, cost, result, attempt, closed): (
                String,
                Option<String>,
                bool,
                f64,
                Option<Value>,
                String,
                bool,
            ) = sqlx::query_as(
                "SELECT t.status::text,t.last_error,t.lease_token IS NOT NULL,t.cost,
                            t.execution_result,a.status,a.finished_at IS NOT NULL
                     FROM public.work t JOIN public.work_attempts a ON a.work_id=t.id
                     WHERE t.id=$1",
            )
            .bind(id)
            .fetch_one(&pool)
            .await?;
            assert_eq!(cost, 0.125);
            assert_eq!(has_lease, !enrolled);
            assert_eq!(closed, enrolled);
            match (enrolled, cancelled) {
                (true, true) => {
                    assert_eq!((status.as_str(), attempt.as_str()), ("ERROR", "CANCELLED"));
                    assert_eq!(error.as_deref(), Some("Synthetic cancellation"));
                    assert!(result.is_none());
                }
                (true, false) => {
                    assert_eq!((status.as_str(), attempt.as_str()), ("ERROR", "ERROR"));
                    assert_eq!(
                        error.as_deref(),
                        Some("The native Work planning lease expired.")
                    );
                    assert_eq!(result.expect("expired phase result")["success"], false);
                }
                (false, _) => {
                    assert_eq!((status.as_str(), attempt.as_str()), ("PLAN", "CLAIMED"));
                    assert!(error.is_none() && result.is_none());
                }
            }
        }
        Ok(())
    }
}
