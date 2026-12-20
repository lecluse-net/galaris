//! Advance a published flat text plan only on its current child's durable receipt.

use super::advance::{LeafOutcome, TerminalLeaf, reported_blocker, terminal_leaf_in};
use super::workflow::closing::{Proof, Report};
use super::{
    HOLD, InferenceStore, MAX_PUBLISHED_LEAVES, PlanPublishError, PlanStep, PlanningEvidence,
    Postgres, PreparedPlan, Receipt, Source, Transaction, Uuid, Value, WORKER, children, json,
    lock_source, parked_receipt, settled_plan,
};
use serde::{Deserialize, Serialize};

const KEY: &str = "native_plan_progress";
const VERSION: &str = "galaris.native-task-plan-progress/v1";

#[derive(Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CompletedLeaf {
    leaf_id: Uuid,
    pub(super) attempt_id: Uuid,
    run_id: Uuid,
    inference_id: Uuid,
    lease_token: Uuid,
}

impl From<&TerminalLeaf> for CompletedLeaf {
    fn from(leaf: &TerminalLeaf) -> Self {
        Self {
            leaf_id: leaf.work_id,
            attempt_id: leaf.attempt_id,
            run_id: leaf.run_id,
            inference_id: leaf.inference_id,
            lease_token: leaf.lease_token,
        }
    }
}

impl CompletedLeaf {
    pub(super) fn names(&self, work_id: Uuid) -> bool {
        self.leaf_id == work_id
            && !self.leaf_id.is_nil()
            && !self.attempt_id.is_nil()
            && !self.run_id.is_nil()
            && !self.inference_id.is_nil()
            && !self.lease_token.is_nil()
    }
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Progress {
    schema_version: String,
    publication: PlanningEvidence,
    completed: Vec<CompletedLeaf>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    closing: Vec<Proof>,
}

impl Progress {
    fn read(
        value: &Value,
        evidence: PlanningEvidence,
        children: &[Uuid],
        cursor: usize,
    ) -> Option<Self> {
        if children.is_empty() || children.len() > MAX_PUBLISHED_LEAVES || cursor > children.len() {
            return None;
        }
        if cursor == 0 {
            return value.is_null().then(|| Self {
                schema_version: VERSION.into(),
                publication: evidence,
                completed: Vec::new(),
                closing: Vec::new(),
            });
        }
        let progress = Self::deserialize(value).ok()?;
        (children.len() > 1
            && progress.schema_version == VERSION
            && progress.publication == evidence
            && progress.completed.len() + progress.closing.len() == cursor
            && (progress.closing.is_empty()
                || (cursor < children.len()
                    && progress.closing[0].failed()
                    && progress
                        .closing
                        .iter()
                        .zip(&children[progress.completed.len()..])
                        .all(|(item, id)| item.names(*id))))
            && progress
                .completed
                .iter()
                .zip(children)
                .all(|(entry, child)| entry.names(*child)))
        .then_some(progress)
    }
}

/// Check the archived source marker at provider admission. The Work proof also
/// requires the live cursor, revision, receipt, scope and child lease.
pub(in crate::app::work) fn matches_current(
    value: &Value,
    evidence: PlanningEvidence,
    children: &[Uuid],
    cursor: usize,
) -> bool {
    Progress::read(value, evidence, children, cursor).is_some()
}

pub(in crate::app::work) fn cursor(plan: &Value) -> Result<usize, PlanPublishError> {
    plan["cursor"]
        .as_u64()
        .and_then(|cursor| usize::try_from(cursor).ok())
        .filter(|cursor| *cursor <= MAX_PUBLISHED_LEAVES)
        .ok_or(PlanPublishError::Conflict)
}

pub(in crate::app::work) fn revision(
    published: i32,
    ordinal: usize,
) -> Result<i32, PlanPublishError> {
    i32::try_from(ordinal)
        .ok()
        .and_then(|ordinal| published.checked_add(ordinal))
        .ok_or(PlanPublishError::Conflict)
}

pub(super) struct VerifiedParked {
    pub source: Source,
    pub publication: Receipt,
    pub plan: PreparedPlan,
    pub cursor: usize,
    pub completed: Vec<TerminalLeaf>,
    pub closing: Vec<Report>,
}

/// Acquire the root and original publication attempt before the existing child
/// rows. Recheck the immutable plan and its completed prefix before reuse.
pub(super) async fn verified_parked_in(
    store: &InferenceStore,
    tx: &mut Transaction<'_, Postgres>,
    evidence: PlanningEvidence,
) -> Result<VerifiedParked, PlanPublishError> {
    let source = lock_source(tx, evidence).await?;
    let publication = parked_receipt(&source, evidence)?;
    let saved = source.plan.as_ref().ok_or(PlanPublishError::Conflict)?;
    let cursor = cursor(saved)?;
    let (mut plan, _) = settled_plan(store, tx, evidence, &source, None).await?;
    plan.plan["cursor"] = json!(cursor);
    let progress = Progress::read(
        &source.attempt_data[KEY],
        evidence,
        &publication.children,
        cursor,
    )
    .ok_or(PlanPublishError::Conflict)?;
    if let Some(first) = progress.closing.first() {
        plan.plan["failure_work_id"] = json!(first.work_id);
    }
    if *saved != plan.plan
        || plan.leaves.len() != publication.children.len()
        || children(tx, evidence.work_id).await? != publication.children
    {
        return Err(PlanPublishError::Conflict);
    }
    let completed =
        verify_prefix(store, tx, &source, &publication, &plan.leaves, &progress).await?;
    let closing = super::workflow::closing::verify(
        store,
        tx,
        &source,
        &publication,
        &plan.leaves,
        completed.len(),
        &progress.closing,
    )
    .await?;
    Ok(VerifiedParked {
        source,
        publication,
        plan,
        cursor,
        completed,
        closing,
    })
}

pub(super) async fn verify_completed_in(
    store: &InferenceStore,
    tx: &mut Transaction<'_, Postgres>,
    source: &Source,
    publication: &Receipt,
    expected_leaves: &[PlanStep],
    cursor: usize,
) -> Result<Vec<TerminalLeaf>, PlanPublishError> {
    let progress = Progress::read(
        &source.attempt_data[KEY],
        publication.evidence,
        &publication.children,
        cursor,
    )
    .ok_or(PlanPublishError::Conflict)?;
    if !progress.closing.is_empty() {
        return Err(PlanPublishError::Conflict);
    }
    verify_prefix(store, tx, source, publication, expected_leaves, &progress).await
}

async fn verify_prefix(
    store: &InferenceStore,
    tx: &mut Transaction<'_, Postgres>,
    source: &Source,
    publication: &Receipt,
    expected_leaves: &[PlanStep],
    progress: &Progress,
) -> Result<Vec<TerminalLeaf>, PlanPublishError> {
    if expected_leaves.len() != publication.children.len() {
        return Err(PlanPublishError::Conflict);
    }
    let mut completed = Vec::with_capacity(progress.completed.len());
    for (ordinal, archived) in progress.completed.iter().enumerate() {
        let leaf = terminal_leaf_in(
            store,
            tx,
            source,
            publication,
            &expected_leaves[ordinal],
            ordinal,
            LeafOutcome::Succeeded,
        )
        .await?
        .ok_or(PlanPublishError::Conflict)?;
        if CompletedLeaf::from(&leaf) != *archived
            || (reported_blocker(&leaf.result)
                && !super::workflow::recovery::recovered(source, leaf.work_id))
        {
            return Err(PlanPublishError::Conflict);
        }
        completed.push(leaf);
    }
    Ok(completed)
}

/// The caller commits this transition before trying to reserve the next step.
/// A replay observes the new cursor and never reuses a previous leaf's lease.
pub(super) async fn advance_in(
    store: &InferenceStore,
    tx: &mut Transaction<'_, Postgres>,
    parked: &VerifiedParked,
) -> Result<bool, PlanPublishError> {
    let (source, publication, cursor) = (&parked.source, &parked.publication, parked.cursor);
    if publication.children.len() <= 1 || !parked.closing.is_empty() {
        return Err(PlanPublishError::Conflict);
    }
    let expected = parked
        .plan
        .leaves
        .get(cursor)
        .ok_or(PlanPublishError::Conflict)?;
    let Some(leaf) = terminal_leaf_in(
        store,
        tx,
        source,
        publication,
        expected,
        cursor,
        LeafOutcome::Succeeded,
    )
    .await?
    else {
        return Ok(false);
    };
    if reported_blocker(&leaf.result) && !super::workflow::recovery::recovered(source, leaf.work_id)
    {
        return Err(PlanPublishError::Unsupported);
    }
    let mut progress = Progress::read(
        &source.attempt_data[KEY],
        publication.evidence,
        &publication.children,
        cursor,
    )
    .ok_or(PlanPublishError::Conflict)?;
    progress.completed.push(CompletedLeaf::from(&leaf));
    persist(tx, parked, progress).await
}

pub(super) async fn start_closing(
    tx: &mut Transaction<'_, Postgres>,
    parked: &VerifiedParked,
    transitions: Vec<Proof>,
) -> Result<bool, PlanPublishError> {
    let mut progress = Progress::read(
        &parked.source.attempt_data[KEY],
        parked.publication.evidence,
        &parked.publication.children,
        parked.cursor,
    )
    .ok_or(PlanPublishError::Conflict)?;
    progress.closing.extend(transitions);
    persist(tx, parked, progress).await
}

async fn persist(
    tx: &mut Transaction<'_, Postgres>,
    parked: &VerifiedParked,
    progress: Progress,
) -> Result<bool, PlanPublishError> {
    let (source, publication, cursor) = (&parked.source, &parked.publication, parked.cursor);
    let next = progress.completed.len() + progress.closing.len();
    let mut patch = json!({"cursor":next});
    if let Some(first) = progress.closing.first() {
        if !parked
            .plan
            .leaves
            .get(next)
            .is_some_and(|s| s.run_after_failure)
        {
            return Err(PlanPublishError::Conflict);
        }
        patch["failure_work_id"] = json!(first.work_id);
    }
    let updated = sqlx::query(
        "UPDATE public.work SET plan=plan||$4::jsonb,
             revision=$7,updated_at=clock_timestamp()
         WHERE id=$1 AND revision=$2 AND lease_owner=$3 AND status='PLAN' AND paused
           AND NOT cancel_requested AND deleted_at IS NULL AND data->'pause_reasons'=$5
           AND lease_token IS NULL AND lease_expires_at IS NULL AND plan->'cursor'=$6",
    )
    .bind(publication.evidence.work_id)
    .bind(source.revision)
    .bind(WORKER)
    .bind(patch)
    .bind(json!([HOLD]))
    .bind(json!(cursor))
    .bind(revision(publication.parent_revision, next)?)
    .execute(&mut **tx)
    .await?;
    let recorded = sqlx::query(
        "UPDATE public.work_attempts SET data=data || jsonb_build_object($2::text,$3::jsonb)
         WHERE id=$1 AND worker_id=$4 AND phase='PLAN' AND status='SUCCESS'
           AND lease_token=$5 AND finished_at IS NOT NULL AND COALESCE(data->$2,'null')=$6",
    )
    .bind(publication.evidence.attempt_id)
    .bind(KEY)
    .bind(sqlx::types::Json(progress))
    .bind(WORKER)
    .bind(publication.evidence.lease_token)
    .bind(&source.attempt_data[KEY])
    .execute(&mut **tx)
    .await?;
    if updated.rows_affected() != 1 || recorded.rows_affected() != 1 {
        return Err(PlanPublishError::Conflict);
    }
    crate::app::work::control::publish(tx, publication.evidence.work_id).await?;
    Ok(true)
}
