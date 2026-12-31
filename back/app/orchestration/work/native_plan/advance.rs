//! Reserve synthesis after each published leaf has a durable text result.

use serde::Deserialize;

use super::{
    Acquire, FromRow, HOLD, InferenceRequest, InferenceState, InferenceStore, MAX_PUBLISHED_LEAVES,
    Output, PlanPublishError, PlanStep, PlanningEvidence, Postgres, RECEIPT_VERSION, Receipt,
    Serialize, Source, Transaction, Uuid, Value, WORKER, WorkClaim, WorkDriver, children,
    frozen_plan_limits, json, lock_published_source_in, lock_source, progress, settled_plan,
    synthesis_input::{SynthesisLeaf, ordered_leaf_text},
    text_result_contract,
};
use crate::app::orchestration::work::{
    execution::RECEIPT_KEY,
    native_text::{completion_projection, failure_message},
};

const STAGE_KEY: &str = "native_plan_synthesis";
// Persisted receipt versions survive the public Work rename.
const STAGE_VERSION_V1: &str = "galaris.native-task-plan-synthesis/v1";
const STAGE_VERSION_V2: &str = "galaris.native-task-plan-synthesis/v2";
const STAGE_VERSION_V3: &str = "galaris.native-task-plan-synthesis/v3";

#[cfg(test)]
#[path = "../../tests/work/native_plan/advance/mod.rs"]
pub(super) mod tests;

/// Internal reservation. The future Work attempt and inference use these exact IDs.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(in crate::app::orchestration::work) struct SynthesisStage {
    schema_version: String,
    pub publication: PlanningEvidence,
    pub published_revision: i32,
    pub parent_revision: i32,
    pub leaf_id: Uuid,
    pub leaf_attempt_id: Uuid,
    pub leaf_run_id: Uuid,
    pub leaf_inference_id: Uuid,
    pub leaf_lease_token: Uuid,
    pub attempt_id: Uuid,
    pub run_id: Uuid,
    pub inference_id: Uuid,
    pub lease_token: Uuid,
    pub aggregate: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
    pub leaf_cost: f64,
    pub base_cost: f64,
    pub execution_scope: Value,
    default_language: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    following_leaf: Option<SealedLeaf>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    remaining_leaves: Vec<SealedLeaf>,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct SealedLeaf {
    work_id: Uuid,
    attempt_id: Uuid,
    run_id: Uuid,
    inference_id: Uuid,
    lease_token: Uuid,
    cost: f64,
}

impl SynthesisStage {
    pub fn leaf_count(&self) -> usize {
        1 + usize::from(self.following_leaf.is_some()) + self.remaining_leaves.len()
    }

    pub fn child_cost(&self) -> f64 {
        self.following_receipts()
            .fold(self.leaf_cost, |total, leaf| total + leaf.cost)
    }

    pub fn child_ids(&self) -> Vec<Uuid> {
        self.receipts().map(|leaf| leaf.work_id).collect()
    }

    fn following_receipts(&self) -> impl Iterator<Item = &SealedLeaf> {
        self.following_leaf.iter().chain(&self.remaining_leaves)
    }

    fn receipts(&self) -> impl Iterator<Item = SealedLeaf> + '_ {
        std::iter::once(SealedLeaf {
            work_id: self.leaf_id,
            attempt_id: self.leaf_attempt_id,
            run_id: self.leaf_run_id,
            inference_id: self.leaf_inference_id,
            lease_token: self.leaf_lease_token,
            cost: self.leaf_cost,
        })
        .chain(self.following_receipts().copied())
    }

    pub(in crate::app::orchestration::work) fn validate_shape(&self) -> Result<(), PlanPublishError> {
        let version = match (self.following_leaf.is_some(), self.remaining_leaves.len()) {
            (false, 0) => STAGE_VERSION_V1,
            (true, 0) => STAGE_VERSION_V2,
            (false, suffix) if suffix >= 2 => STAGE_VERSION_V3,
            _ => return Err(PlanPublishError::Conflict),
        };
        let length = self.leaf_count();
        if self.schema_version != version
            || length > MAX_PUBLISHED_LEAVES
            || progress::revision(self.published_revision, length)? != self.parent_revision
            || !valid_cost(self.child_cost())
            || !valid_cost(self.base_cost)
        {
            return Err(PlanPublishError::Conflict);
        }
        let mut work = std::collections::HashSet::with_capacity(length);
        let mut inferences = std::collections::HashSet::with_capacity(length);
        if self.receipts().any(|leaf| {
            !valid_cost(leaf.cost)
                || !work.insert(leaf.work_id)
                || !inferences.insert(leaf.inference_id)
        }) {
            return Err(PlanPublishError::Conflict);
        }
        Ok(())
    }

    /// Compare the ordered receipt identities. The caller also checks the
    /// progress schema, publication, and live authorization.
    pub(in crate::app::orchestration::work) fn matches_archived_progress(&self, progress: &Value) -> bool {
        if self.leaf_count() == 1 {
            return progress.is_null();
        }
        let Some(completed) = progress["completed"].as_array() else {
            return false;
        };
        completed.len() == self.leaf_count()
            && completed.iter().zip(self.receipts()).all(|(stored, leaf)| {
                *stored
                    == json!({
                        "leaf_id":leaf.work_id,"attempt_id":leaf.attempt_id,"run_id":leaf.run_id,
                        "inference_id":leaf.inference_id,"lease_token":leaf.lease_token,
                    })
            })
    }
}

fn valid_cost(cost: f64) -> bool {
    cost.is_finite() && cost >= 0.0
}

#[derive(FromRow)]
struct Leaf {
    attempt_id: Uuid,
    lease_token: Uuid,
    label: String,
    objective: String,
    feedback: Option<String>,
    last_error: Option<String>,
    cost: f64,
    attempt_cost: f64,
    data: Value,
    attempt_data: Value,
}

#[derive(Clone, Copy)]
pub(super) enum LeafOutcome {
    Succeeded,
    Failed,
}

impl LeafOutcome {
    fn work_status(self) -> &'static str {
        match self {
            Self::Succeeded => "SUCCESS",
            Self::Failed => "ERROR",
        }
    }

    fn accepts(self, state: InferenceState) -> bool {
        match self {
            Self::Succeeded => state == InferenceState::Completed,
            // The Work owner closed the attempt with ERROR and no retry. A
            // worker interruption is terminal here, never a successful leaf.
            Self::Failed => matches!(
                state,
                InferenceState::Failed | InferenceState::Interrupted | InferenceState::Stopped
            ),
        }
    }
}

pub(super) struct TerminalLeaf {
    pub work_id: Uuid,
    pub attempt_id: Uuid,
    pub run_id: Uuid,
    pub inference_id: Uuid,
    pub lease_token: Uuid,
    pub label: String,
    pub feedback: Option<String>,
    pub result: String,
    pub cost: f64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LeafRun {
    inference_id: Uuid,
    claim: WorkClaim,
    base_cost: f64,
}

/// Acquire the root before reading the publication or touching a leaf. Call in
/// a fresh transaction after leaf settlement released its shared parent lock.
/// The savepoint keeps the cursor and the immutable reservation atomic even
/// when the caller uses its transaction for additional independent work.
pub(in crate::app::orchestration::work) async fn reserve_synthesis_in(
    store: &InferenceStore,
    transaction: &mut Transaction<'_, Postgres>,
    evidence: PlanningEvidence,
) -> Result<Option<SynthesisStage>, PlanPublishError> {
    let mut savepoint = transaction.begin().await?;
    let result = reserve_locked(store, &mut savepoint, evidence).await;
    if result.is_ok() {
        savepoint.commit().await?;
    } else {
        savepoint.rollback().await?;
    }
    result
}

async fn reserve_locked(
    store: &InferenceStore,
    tx: &mut Transaction<'_, Postgres>,
    evidence: PlanningEvidence,
) -> Result<Option<SynthesisStage>, PlanPublishError> {
    sqlx::query_scalar::<_, Uuid>("SELECT id FROM public.work WHERE id=$1 FOR UPDATE")
        .bind(evidence.work_id)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(PlanPublishError::Forbidden)?;
    // Read again after the root lock. A concurrent reservation may have
    // committed both rows while this transaction waited for that lock.
    let source = lock_source(tx, evidence).await?;
    let publication = Receipt::deserialize(&source.attempt_data["native_plan_publication"])
        .map_err(|_| PlanPublishError::Conflict)?;
    let previous = source
        .attempt_data
        .get(STAGE_KEY)
        .map(SynthesisStage::deserialize)
        .transpose()
        .map_err(|_| PlanPublishError::Conflict)?;
    let count = publication.children.len();
    let limits = frozen_plan_limits(&source.attempt_data["agent_run"])?;
    if !publication.bounded(limits) || !publication.complete() {
        return Err(PlanPublishError::Unsupported);
    }
    if let Some(stage) = &previous {
        stage.validate_shape()?;
        if stage.leaf_count() != count {
            return Err(PlanPublishError::Conflict);
        }
    }
    let stage_revision = progress::revision(publication.parent_revision, count)?;
    if source.attempt_status != "SUCCESS"
        || source.finished_at.is_none()
        || source.lease_token.is_some()
        || source.lease_expires_at.is_some()
        || !source.paused
        || source.data["pause_reasons"] != json!([HOLD])
        || source.data["result_contract"] != text_result_contract()
        || publication.evidence != evidence
        || publication.schema_version != RECEIPT_VERSION
        || !source.cost.is_finite()
        || source.cost < 0.0
    {
        return Err(PlanPublishError::Conflict);
    }
    let leaves = if count > 1 {
        let parked = progress::verified_parked_in(store, tx, evidence).await?;
        if parked.cursor < count && previous.is_none() {
            return Ok(None);
        }
        if parked.cursor != count
            || parked.completed.len() != count
            || source.revision != stage_revision
        {
            return Err(PlanPublishError::Conflict);
        }
        parked.completed
    } else {
        let expected_revision = if previous.is_some() {
            stage_revision
        } else {
            publication.parent_revision
        };
        if source.revision != expected_revision {
            return Err(PlanPublishError::Conflict);
        }
        let (mut prepared, _) = settled_plan(store, tx, evidence, &source, None).await?;
        let [expected_leaf] = prepared.leaves.as_slice() else {
            return Err(PlanPublishError::Conflict);
        };
        prepared.plan["cursor"] = json!(usize::from(previous.is_some()));
        if source.plan.as_ref() != Some(&prepared.plan)
            || children(tx, evidence.work_id).await? != publication.children
        {
            return Err(PlanPublishError::Conflict);
        }
        let Some(leaf) = terminal_leaf_in(
            store,
            tx,
            &source,
            &publication,
            expected_leaf,
            0,
            LeafOutcome::Succeeded,
        )
        .await?
        else {
            return if previous.is_some() {
                Err(PlanPublishError::Conflict)
            } else {
                Ok(None)
            };
        };
        vec![leaf]
    };
    let language = source.data["language"]
        .as_str()
        .filter(|language| matches!(*language, "en" | "fr" | "zh"))
        .ok_or(PlanPublishError::Unsupported)?;
    let default_language = match &previous {
        Some(stage) => stage.default_language.clone(),
        None => crate::core::params::stored_value_in(&mut **tx, "DEFAULT_LANGUAGE")
            .await?
            .unwrap_or_else(|| "en".into()),
    };
    let warnings = leaves.iter().enumerate()
        .filter(|(_, leaf)| reported_blocker(&leaf.result)
            && !super::workflow::recovery::recovered(&source, leaf.work_id))
        .map(|(index, _)| (index + 1).to_string())
        .collect::<Vec<_>>();
    let warning = (!warnings.is_empty()).then(|| {
        let steps = warnings.join(", ");
        match language {
            "fr" => format!("⚠️ Résultat potentiellement partiel. Étapes ayant signalé une difficulté ({steps})."),
            "zh" => format!("⚠️ 结果可能不完整。以下步骤报告了困难（{steps}）。"),
            _ => format!("⚠️ Results may be partial. Steps reporting a difficulty ({steps})."),
        }
    });
    let aggregate = ordered_leaf_text(
        leaves.iter().map(|leaf| SynthesisLeaf {
            id: leaf.work_id,
            label: &leaf.label,
            failed: false,
            feedback: leaf.feedback.as_deref(),
            execution_result: Some(&leaf.result),
        }),
        language,
        &default_language,
    );
    let (leaf, suffix) = leaves.split_first().ok_or(PlanPublishError::Conflict)?;
    let (version, following_leaf, remaining_leaves) = match suffix {
        [] => (STAGE_VERSION_V1, None, Vec::new()),
        [second] => (STAGE_VERSION_V2, Some(SealedLeaf::from(second)), Vec::new()),
        remaining => (
            STAGE_VERSION_V3,
            None,
            remaining.iter().map(SealedLeaf::from).collect(),
        ),
    };
    let stage = SynthesisStage {
        schema_version: version.into(),
        publication: evidence,
        published_revision: publication.parent_revision,
        parent_revision: stage_revision,
        leaf_id: leaf.work_id,
        leaf_attempt_id: leaf.attempt_id,
        leaf_run_id: leaf.run_id,
        leaf_inference_id: leaf.inference_id,
        leaf_lease_token: leaf.lease_token,
        attempt_id: previous
            .as_ref()
            .map_or_else(Uuid::new_v4, |stage| stage.attempt_id),
        run_id: previous
            .as_ref()
            .map_or_else(Uuid::new_v4, |stage| stage.run_id),
        inference_id: previous
            .as_ref()
            .map_or_else(Uuid::new_v4, |stage| stage.inference_id),
        lease_token: previous
            .as_ref()
            .map_or_else(Uuid::new_v4, |stage| stage.lease_token),
        aggregate,
        warning,
        leaf_cost: leaf.cost,
        base_cost: source.cost,
        execution_scope: source.data["execution_scope"].clone(),
        default_language,
        following_leaf,
        remaining_leaves,
    };
    stage.validate_shape()?;
    if let Some(previous) = previous {
        return if previous == stage {
            Ok(Some(previous))
        } else {
            Err(PlanPublishError::Conflict)
        };
    }
    persist_stage(tx, &stage).await?;
    // The following pass starts synthesis from the committed stage.
    crate::core::websocket::notify(tx, "work.wake", None, Value::Null).await?;
    Ok(Some(stage))
}

impl From<&TerminalLeaf> for SealedLeaf {
    fn from(leaf: &TerminalLeaf) -> Self {
        Self {
            work_id: leaf.work_id,
            attempt_id: leaf.attempt_id,
            run_id: leaf.run_id,
            inference_id: leaf.inference_id,
            lease_token: leaf.lease_token,
            cost: leaf.cost,
        }
    }
}

/// Verify that the exact prefix sealed for a multi-leaf synthesis still matches
/// its publication and the closed leaf receipts. The active root is locked.
pub(super) async fn verify_active_sequence_in(
    store: &InferenceStore,
    tx: &mut Transaction<'_, Postgres>,
    stage: &SynthesisStage,
) -> Result<(), PlanPublishError> {
    let count = stage.leaf_count();
    if count == 1 {
        return Ok(());
    }
    let source = lock_published_source_in(tx, stage.publication).await?;
    let publication = Receipt::deserialize(&source.attempt_data["native_plan_publication"])
        .map_err(|_| PlanPublishError::Conflict)?;
    let original = SynthesisStage::deserialize(&source.attempt_data[STAGE_KEY])
        .map_err(|_| PlanPublishError::Conflict)?;
    let limits = frozen_plan_limits(&source.attempt_data["agent_run"])?;
    if !publication.bounded(limits)
        || !publication.complete()
        || original != *stage
        || publication.evidence != stage.publication
        || publication.schema_version != RECEIPT_VERSION
        || publication.parent_revision != stage.published_revision
        || publication.children != stage.child_ids()
        || source.data["execution_scope"] != stage.execution_scope
        || source.cost != stage.base_cost
    {
        return Err(PlanPublishError::Conflict);
    }
    let (mut plan, _) = settled_plan(store, tx, stage.publication, &source, None).await?;
    plan.plan["cursor"] = json!(count);
    if source.plan.as_ref() != Some(&plan.plan)
        || children(tx, stage.publication.work_id).await? != publication.children
    {
        return Err(PlanPublishError::Conflict);
    }
    let leaves =
        progress::verify_completed_in(store, tx, &source, &publication, &plan.leaves, count)
            .await?;
    if leaves.len() != count || !leaves.iter().map(SealedLeaf::from).eq(stage.receipts()) {
        return Err(PlanPublishError::Conflict);
    }
    Ok(())
}

pub(super) fn reported_blocker(result: &str) -> bool {
    result
        .trim_start_matches(|character: char| {
            character.is_whitespace() || matches!(character, '\u{1c}'..='\u{1f}')
        })
        .get(.."BLOCKED:".len())
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("BLOCKED:"))
}

/// Verify a finished Work result against the native attempt that acknowledged
/// it and the exact operation in the inference journal. The caller holds the
/// locked root and publication and has checked the published graph.
pub(super) async fn terminal_leaf_in(
    store: &InferenceStore,
    tx: &mut Transaction<'_, Postgres>,
    source: &Source,
    publication: &Receipt,
    expected_leaf: &PlanStep,
    ordinal: usize,
    outcome: LeafOutcome,
) -> Result<Option<TerminalLeaf>, PlanPublishError> {
    let leaf_id = publication
        .children
        .get(ordinal)
        .ok_or(PlanPublishError::Conflict)?;
    let admission = super::retry::admission(source, publication, ordinal)?;
    let mut parent_proof = json!(publication.evidence);
    parent_proof["plan_step"] = json!(ordinal);
    parent_proof["parent_revision"] = json!(admission.revision);
    let Some(leaf) = sqlx::query_as::<_, Leaf>(
        "SELECT a.id AS attempt_id,a.lease_token,t.label,t.objective,t.feedback,t.last_error,t.cost,
                a.cost AS attempt_cost,t.data,a.data AS attempt_data
         FROM public.work t JOIN public.work_attempts a ON a.work_id=t.id
         WHERE t.id=$1 AND t.parent_id=$2 AND t.requester_user_id=$3 AND t.agent_id=$4
           AND t.data->'execution_scope'=$5 AND t.data->'language'=$6
           AND t.data->'plan_step'=$10::jsonb
           AND t.data @> '{\"plan_depth\":1}'::jsonb
           AND NOT (t.data ? 'plan_skipped')
           AND (t.data->'plan_blocked_recovered') IS NOT DISTINCT FROM $13::jsonb
           AND t.status=$9::text::workstatus AND t.lease_owner=$7 AND t.lease_token IS NULL
           AND t.lease_expires_at IS NULL AND t.next_attempt_at IS NULL
           AND NOT t.paused AND NOT t.cancel_requested AND t.deleted_at IS NULL
           AND t.plan IS NULL AND t.messages IS NULL AND t.execution_result IS NOT NULL
           AND (t.data->'organization'=$11 OR (t.data->>'organization'='tracked' AND t.data ? 'work_plan')) AND t.effort=$12 AND t.objective_media_type='text/html' AND t.objective IS NOT NULL
           AND NOT EXISTS (SELECT FROM public.work_amendments m WHERE m.work_id=t.id OR
                 (m.work_id=t.parent_id AND (m.source_kind<>'conversation_round' OR m.disposition NOT IN ('AMEND_QUEUED','AMEND_CURRENT')
                     OR m.applied_at IS NULL OR NOT EXISTS (
                       SELECT FROM jsonb_array_elements($5::jsonb->'requirements') requirement
                       WHERE requirement->>'instruction'=m.instruction AND requirement->>'source_reference'=
                           'galaris://work/'||t.parent_id::text||'/amendment/'||m.idempotency_key))))
           AND NOT EXISTS (SELECT FROM public.work related
                           WHERE (related.parent_id=t.id OR related.source_work_id IN (t.id,t.parent_id))
                           AND NOT COALESCE(NOT related.ai AND related.parent_id=related.source_work_id
                               AND NOT related.data ? 'plan_step' AND related.data#>>'{awaiting_reply,kind}'='process',false))
           AND t.attempt_count=$14 AND a.attempt_number=t.attempt_count AND a.phase='DISPATCH'
           AND a.worker_id=$7 AND a.status=$9 AND a.finished_at IS NOT NULL
           AND a.retryable IS FALSE AND a.data->'native_plan_parent'=$8
           AND NOT EXISTS (SELECT FROM public.work_attempts newer WHERE newer.work_id=t.id
                           AND newer.attempt_number>a.attempt_number)
         FOR UPDATE OF t,a",
    )
    .bind(leaf_id)
    .bind(publication.evidence.work_id)
    .bind(source.requester)
    .bind(source.agent_id)
    .bind(&source.data["execution_scope"])
    .bind(&source.data["language"])
    .bind(WORKER)
    .bind(parent_proof)
    .bind(outcome.work_status())
    .bind(json!(ordinal))
    .bind(json!(expected_leaf.organization))
    .bind(crate::app::orchestration::work::native_text::effort_code(expected_leaf.effort))
    .bind(super::workflow::recovery::recovered(source,*leaf_id).then(||json!(true)))
    .bind(admission.number)
    .fetch_optional(&mut **tx)
    .await? else {
        return Ok(None);
    };
    if leaf.label != expected_leaf.label
        || !super::validate::policy_matches(&leaf.data, expected_leaf)
        || leaf.objective != expected_leaf.objective
        || leaf.data["_original_demand"] != expected_leaf.objective
    {
        return Err(PlanPublishError::Forbidden);
    }
    let (run, result, feedback) =
        validate_leaf_receipt(store, tx, *leaf_id, &leaf, source, expected_leaf, outcome).await?;
    if run.base_cost != admission.base {
        return Err(PlanPublishError::Conflict);
    }
    Ok(Some(TerminalLeaf {
        work_id: *leaf_id,
        attempt_id: leaf.attempt_id,
        run_id: run.claim.run_id,
        inference_id: run.inference_id,
        lease_token: leaf.lease_token,
        label: leaf.label,
        feedback,
        result,
        cost: leaf.cost,
    }))
}

async fn validate_leaf_receipt(
    store: &InferenceStore,
    tx: &mut Transaction<'_, Postgres>,
    leaf_id: Uuid,
    leaf: &Leaf,
    source: &Source,
    expected: &PlanStep,
    outcome: LeafOutcome,
) -> Result<(LeafRun, String, Option<String>), PlanPublishError> {
    let run = LeafRun::deserialize(&leaf.attempt_data["native_text"])
        .map_err(|_| PlanPublishError::Forbidden)?;
    let (frozen, authority, state, result) = store
        .terminal_in(tx, run.inference_id)
        .await?
        .ok_or(PlanPublishError::Conflict)?;
    let request = InferenceRequest::deserialize(frozen).map_err(|_| PlanPublishError::Forbidden)?;
    let expected_proof = json!({
        "inference_id":run.inference_id,"lease_token":leaf.lease_token,"claim":run.claim,
    });
    let receipt = &leaf.attempt_data[RECEIPT_KEY][run.inference_id.to_string()];
    if run.claim.work_id != leaf_id
        || run.claim.attempt_id != leaf.attempt_id
        || run.claim.agent_id != source.agent_id
        || run.inference_id.is_nil()
        || leaf.lease_token.is_nil()
        || authority.requester_user_id != Some(source.requester)
        || authority.source_kind.as_deref() != Some("work")
        || authority.source_id.as_deref() != Some(leaf_id.to_string().as_str())
        || authority.origin_claim != Some(expected_proof)
        || authority.authenticated_direct
        || authority.manual_driver != (run.claim.driver == WorkDriver::ClaudeEmbedded)
        || authority.messenger_origin
        || authority.scheduled_worker.is_some()
        || !run.claim.permits(&request)
        || !matches!(request.output, Output::Text)
    {
        return Err(PlanPublishError::Forbidden);
    }
    if !outcome.accepts(state)
        || *receipt != json!({"run_id":run.claim.run_id,"status":state})
        || result.success != matches!(outcome, LeafOutcome::Succeeded)
        || result.structured_output.is_some()
        || result.tools_used.iter().any(|name| {
            !expected.tools.contains(name)
                && !(matches!(name.as_str(),"work_get"|"work_update")
                    && expected.organization
                        == crate::app::dispatch::plan::StepOrganization::Tracked)
        })
        || !valid_cost(run.base_cost)
        || !result.cost.is_finite()
        || result.cost < 0.0
        || run.base_cost + result.cost != leaf.cost
        || result.cost != leaf.attempt_cost
    {
        return Err(PlanPublishError::Conflict);
    }
    let error = (!result.success).then(|| failure_message(&result, leaf.lease_token));
    let expected_feedback = error.as_deref().or_else(|| {
        let text = result.result.trim();
        (!text.is_empty()).then_some(text)
    });
    // JSONB expands scientific notation, while serde_json can compare numbers
    // by their original spelling. Compare the canonical projection as JSONB.
    // The locked terminal leaf query above requires a single attempt.
    let (mut projection, blocked) = completion_projection(
        &result,
        error.as_deref(),
        leaf.attempt_data.get("native_mutations").is_some(),
        leaf.data.get("work_plan"),
    )?;
    let compact = crate::app::orchestration::work::result_content::compact(
        tx, leaf_id, run.inference_id, &mut projection,
    ).await?;
    let feedback = expected_feedback.map(str::to_owned);
    let stored_feedback = if compact {
        expected_feedback.map(crate::app::orchestration::work::result_content::preview)
    } else {
        feedback.clone()
    };
    if leaf.last_error != error || leaf.feedback != stored_feedback {
        return Err(PlanPublishError::Conflict);
    }
    if leaf.data["objective_blocker"] != json!(blocked) {
        return Err(PlanPublishError::Conflict);
    }
    let matching_projection = sqlx::query_scalar::<_, bool>(
        "SELECT execution_result=$2::jsonb FROM public.work WHERE id=$1",
    )
    .bind(leaf_id)
    .bind(projection)
    .fetch_one(&mut **tx)
    .await?;
    if !matching_projection {
        return Err(PlanPublishError::Conflict);
    }
    Ok((
        run,
        blocked
            .map(|reason| format!("BLOCKED: {reason}\n{}", result.result))
            .unwrap_or(result.result),
        feedback,
    ))
}

async fn persist_stage(
    tx: &mut Transaction<'_, Postgres>,
    stage: &SynthesisStage,
) -> Result<(), PlanPublishError> {
    if stage.leaf_count() == 1 {
        let updated = sqlx::query(
            "UPDATE public.work SET plan=jsonb_set(plan,'{cursor}','1'::jsonb),
                                 updated_at=clock_timestamp(),revision=$4
         WHERE id=$1 AND revision=$2 AND lease_owner=$3 AND status='PLAN' AND paused
           AND data->'pause_reasons'=$5 AND NOT cancel_requested AND deleted_at IS NULL
           AND lease_token IS NULL AND lease_expires_at IS NULL AND plan->'cursor'='0'::jsonb",
        )
        .bind(stage.publication.work_id)
        .bind(stage.published_revision)
        .bind(WORKER)
        .bind(stage.parent_revision)
        .bind(json!([HOLD]))
        .execute(&mut **tx)
        .await?;
        if updated.rows_affected() != 1 {
            return Err(PlanPublishError::Conflict);
        }
    }
    let recorded = sqlx::query(
        "UPDATE public.work_attempts SET data=data || jsonb_build_object($2::text,$3::jsonb)
         WHERE id=$1 AND status='SUCCESS' AND finished_at IS NOT NULL AND NOT (data ? $2)",
    )
    .bind(stage.publication.attempt_id)
    .bind(STAGE_KEY)
    .bind(sqlx::types::Json(stage))
    .execute(&mut **tx)
    .await?;
    if recorded.rows_affected() != 1 {
        return Err(PlanPublishError::Conflict);
    }
    Ok(())
}
