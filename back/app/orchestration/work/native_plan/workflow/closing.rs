//! A failed plan may still owe explicitly requested closing reports. Only
//! those leaves remain eligible. The first failure owns the terminal outcome.
use super::*;
use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum State {
    Failed,
    Blocked,
    Stopped(Uuid),
    Skipped,
    Completed,
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(in crate::app::orchestration::work::native_plan) struct Proof {
    pub(in crate::app::orchestration::work::native_plan) work_id: Uuid,
    state: State,
    receipt: Option<progress::CompletedLeaf>,
}

impl Proof {
    pub(in crate::app::orchestration::work::native_plan) fn names(&self, id: Uuid) -> bool {
        self.work_id == id
            && !id.is_nil()
            && match self.state {
                State::Stopped(attempt) => !attempt.is_nil() && self.receipt.is_none(),
                State::Skipped => self.receipt.is_none(),
                _ => self
                    .receipt
                    .as_ref()
                    .is_some_and(|receipt| receipt.names(id)),
            }
    }

    pub(in crate::app::orchestration::work::native_plan) fn failed(&self) -> bool {
        matches!(
            self.state,
            State::Failed | State::Stopped(_) | State::Blocked
        )
    }
}

pub(in crate::app::orchestration::work::native_plan) struct Report {
    proof: Proof,
    label: String,
    text: String,
    cost: f64,
}

impl Report {
    pub(in crate::app::orchestration::work::native_plan) fn failed_attempt(&self) -> Option<Uuid> {
        if self.proof.state != State::Failed {
            return None;
        }
        self.proof
            .receipt
            .as_ref()
            .map(|receipt| receipt.attempt_id)
    }

    pub(in crate::app::orchestration::work::native_plan) fn blocked(&self) -> bool {
        self.proof.state == State::Blocked
    }

    pub(in crate::app::orchestration::work::native_plan) fn cost(&self) -> f64 {
        self.cost
    }

    pub(in crate::app::orchestration::work::native_plan) fn context(&self) -> (&str, Uuid, &str, &str) {
        let status = match self.proof.state {
            State::Blocked => "BLOCKED",
            State::Completed => "SUCCESS",
            State::Skipped => "SKIPPED",
            _ => "ERROR",
        };
        (&self.label, self.proof.work_id, status, &self.text)
    }

    fn result(&self) -> SynthesisLeaf<'_> {
        SynthesisLeaf {
            id: self.proof.work_id,
            label: &self.label,
            failed: self.proof.failed(),
            feedback: Some(&self.text),
            execution_result: None,
        }
    }
}

async fn settled(
    store: &InferenceStore,
    tx: &mut Tx<'_>,
    source: &Source,
    publication: &Receipt,
    step: &PlanStep,
    index: usize,
    include_success: bool,
) -> Result<Option<Report>, PlanPublishError> {
    let id = publication.children[index];
    let row:Option<(String,Option<String>)>=sqlx::query_as(
        "SELECT status::text,COALESCE('BLOCKED: '||(data->>'objective_blocker'),execution_result->>'result')
         FROM public.work WHERE id=$1 AND status IN ('SUCCESS','ERROR') AND lease_token IS NULL
           AND deleted_at IS NULL FOR UPDATE")
        .bind(id).fetch_optional(&mut **tx).await?;
    let Some((status, output)) = row else {
        return Ok(None);
    };
    let unverified_discovery = publication.early_reports.is_some()
        && if publication.series.is_some() {
            source.plan.as_ref().is_some_and(|plan| {
                let current = &plan["steps"][index];
                current["discovery"] == true
                    && plan["inventories"]
                        .get(current["source_step"].to_string())
                        .is_none()
            })
        } else {
            index == 0 && publication.inventory_items.is_none()
        };
    let (state, outcome) = if status == "ERROR" {
        (State::Failed, LeafOutcome::Failed)
    // Preserve already archived closing reports. A new successful step
    // remains successful even if its text reports a blocker.
    } else if include_success && output.as_deref().is_some_and(advance::reported_blocker) {
        (State::Blocked, LeafOutcome::Succeeded)
    } else if unverified_discovery {
        // A provider can finish while returning an invalid inventory. Retain
        // that exact successful receipt, but never trust or pass on its URI.
        (State::Failed, LeafOutcome::Succeeded)
    } else if include_success {
        (State::Completed, LeafOutcome::Succeeded)
    } else {
        return Ok(None);
    };
    let report = if let Some(leaf) =
        advance::terminal_leaf_in(store, tx, source, publication, step, index, outcome).await?
    {
        let text = if state == State::Failed
            && unverified_discovery
            && status == "SUCCESS"
        {
            "The Data inventory could not be verified against its authorized discovery receipt."
                .to_owned()
        } else if state == State::Blocked {
            leaf.result.clone()
        } else {
            leaf.feedback
                .clone()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| leaf.result.clone())
        };
        Report {
            proof: Proof {
                work_id: id,
                state,
                receipt: Some((&leaf).into()),
            },
            label: leaf.label,
            text,
            cost: leaf.cost,
        }
    } else if state == State::Failed
        && let Some((attempt, reason, cost)) =
            closed_leaf_without_result(tx, source, publication, step, index).await?
    {
        Report {
            proof: Proof {
                work_id: id,
                state: State::Stopped(attempt),
                receipt: None,
            },
            label: step.label.clone(),
            text: reason,
            cost,
        }
    } else {
        return Err(PlanPublishError::Conflict);
    };
    if !valid_cost(report.cost) {
        return Err(PlanPublishError::Forbidden);
    }
    Ok(Some(report))
}

pub(in crate::app::orchestration::work::native_plan) async fn verify(
    store: &InferenceStore,
    tx: &mut Tx<'_>,
    source: &Source,
    publication: &Receipt,
    steps: &[PlanStep],
    prefix: usize,
    archived: &[Proof],
) -> Result<Vec<Report>, PlanPublishError> {
    let mut reports = Vec::new();
    if archived.is_empty() {
        return Ok(reports);
    }
    if !steps
        .get(prefix + archived.len())
        .is_some_and(|s| s.run_after_failure)
    {
        return Err(PlanPublishError::Conflict);
    }
    for (offset, proof) in archived.iter().enumerate() {
        let index = prefix + offset;
        let step = &steps[index];
        let report = if offset > 0 && !step.run_after_failure {
            let exists:bool=sqlx::query_scalar(
                "SELECT EXISTS(SELECT FROM public.work w WHERE w.id=$1 AND parent_id=$2
                   AND w.status='ERROR' AND w.deleted_at IS NULL AND NOT paused AND NOT cancel_requested
                   AND attempt_count=0 AND cost=0 AND lease_token IS NULL AND lease_owner=$3
                   AND data->'plan_step'=$4 AND data->'plan_skipped'='true'::jsonb
                   AND data->'plan_skipped_after_work_id'=to_jsonb($5::uuid)
                   AND data->'execution_scope'=$6 AND objective=$7 AND label=$8
                   AND NOT EXISTS(SELECT FROM public.work_attempts a WHERE a.work_id=w.id)
                 FOR SHARE OF w)")
                .bind(proof.work_id).bind(publication.evidence.work_id).bind(WORKER)
                .bind(json!(index)).bind(archived[0].work_id).bind(&source.data["execution_scope"])
                .bind(&step.objective).bind(&step.label).fetch_one(&mut **tx).await?;
            if !exists {
                return Err(PlanPublishError::Conflict);
            }
            Report {
                proof: Proof {
                    work_id: proof.work_id,
                    state: State::Skipped,
                    receipt: None,
                },
                label: step.label.clone(),
                text: "Skipped after failure.".into(),
                cost: 0.0,
            }
        } else {
            settled(store, tx, source, publication, step, index, true)
                .await?
                .ok_or(PlanPublishError::Conflict)?
        };
        if report.proof != *proof {
            return Err(PlanPublishError::Conflict);
        }
        reports.push(report);
    }
    Ok(reports)
}

pub(super) async fn reconcile(
    tx: &mut Tx<'_>,
    store: &InferenceStore,
    root: &Root,
    parked: &VerifiedParked,
    invalid_inventory: bool,
) -> Result<bool, PlanPublishError> {
    let VerifiedParked {
        source,
        publication,
        plan,
        cursor,
        completed,
        closing,
    } = parked;
    let index = *cursor;
    let current = settled(
        store,
        tx,
        source,
        publication,
        &plan.leaves[index],
        index,
        !closing.is_empty() || invalid_inventory,
    )
    .await?;
    let Some(mut current) = current else {
        return Ok(false);
    };
    if closing.is_empty() && super::super::collection::close_early(tx, parked).await? {
        return Ok(true);
    }
    if invalid_inventory {
        current.proof.state = State::Failed;
        current.text =
            "The Data inventory could not be verified against its authorized discovery receipt."
                .to_owned();
    }
    let first = closing.first().unwrap_or(&current);
    let leaf_id = first.proof.work_id;
    let language = source.data["language"]
        .as_str()
        .ok_or(PlanPublishError::Unsupported)?;
    let default_language = crate::core::params::stored_value_in(&mut **tx, "DEFAULT_LANGUAGE")
        .await?
        .unwrap_or_else(|| "en".into());
    let diagnostic = skipped_after_failure(language, &default_language, &first.label);
    let mut skipped = Vec::new();
    for (ordinal, step) in plan.leaves.iter().enumerate().skip(index + 1) {
        if step.run_after_failure {
            let transitions = std::iter::once(current.proof).chain(skipped).collect();
            return progress::start_closing(tx, parked, transitions).await;
        }
        let id = publication.children[ordinal];
        if !close_held_leaf(
            tx,
            root,
            id,
            ordinal,
            &diagnostic,
            Some(leaf_id),
            Some(step),
        )
        .await?
        {
            return Err(PlanPublishError::Conflict);
        }
        skipped.push(Proof {
            work_id: id,
            state: State::Skipped,
            receipt: None,
        });
    }
    let previous = completed.iter().map(|leaf| SynthesisLeaf {
        id: leaf.work_id,
        label: &leaf.label,
        failed: false,
        feedback: leaf.feedback.as_deref(),
        execution_result: Some(&leaf.result),
    });
    let reports = closing
        .iter()
        .chain([&current])
        .filter(|r| r.proof.state != State::Skipped);
    let child_cost = completed.iter().map(|l| l.cost).sum::<f64>()
        + reports.clone().map(|r| r.cost).sum::<f64>();
    let total = root.cost + child_cost;
    if !valid_cost(root.cost) || !valid_cost(child_cost) || !valid_cost(total) {
        return Err(PlanPublishError::Forbidden);
    }
    let failed = first.proof.state != State::Blocked;
    let aggregate = if failed {
        ordered_leaf_text(
            reports
                .clone()
                .filter(|r| r.proof.failed())
                .map(Report::result)
                .chain(previous)
                .chain(reports.filter(|r| !r.proof.failed()).map(Report::result)),
            language,
            &default_language,
        )
    } else {
        ordered_leaf_text(
            previous.chain(reports.map(Report::result)),
            language,
            &default_language,
        )
    };
    let feedback = aggregate.clone();
    let error = if failed || source.data.get("blocked_recovery").is_some() {
        &feedback
    } else {
        BLOCKED_UNSUPPORTED
    };
    let execution_result = failure(
        &root.objective,
        &aggregate,
        child_cost,
        json!({"child_work_ids":publication.children}),
    );
    let updated = sqlx::query(
        "UPDATE public.work SET status='ERROR',cost=$4,feedback=$5,last_error=$6,
             execution_result=$7,paused=false,next_attempt_at=NULL,
             data=data-'_agent_run_identity'-'pause_reasons'-'objective_blocker',
             plan=plan||jsonb_build_object('failure_work_id',$8::text,'accounted_child_cost',$9::double precision),
             updated_at=clock_timestamp(),revision=revision+1
         WHERE id=$1 AND revision=$2 AND lease_owner=$3 AND status='PLAN' AND paused
           AND NOT cancel_requested AND deleted_at IS NULL AND execution_result IS NULL
           AND lease_token IS NULL AND lease_expires_at IS NULL
           AND plan->'cursor'=$10::jsonb AND plan->'accounted_child_cost' IS NULL",
    )
    .bind(root.id)
    .bind(root.revision)
    .bind(WORKER)
    .bind(total)
    .bind(&feedback)
    .bind(error)
    .bind(execution_result)
    .bind(leaf_id.to_string())
    .bind(child_cost)
    .bind(json!(cursor))
    .execute(&mut **tx)
    .await?;
    if updated.rows_affected() != 1 {
        return Err(PlanPublishError::Conflict);
    }
    crate::app::work::control::publish(tx, root.id).await?;
    Ok(true)
}
