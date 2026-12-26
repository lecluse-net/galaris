//! Compatibility for recovery attempts already submitted before blocker
//! reports became advisory. New reports never start a planner decision.
use super::super::{PreparedPlan, materialize_leaves, validate};
use super::*;
use crate::app::dispatch::plan::{PlanScope, Recovery, RecoveryOutcome};
use std::collections::BTreeSet;
mod apply;

const KEY: &str = "native_plan_recovery";
const STATE: &str = "blocked_recovery";

pub(in crate::app::work) fn schema() -> &'static Value {
    static SCHEMA: std::sync::LazyLock<Value> = std::sync::LazyLock::new(|| {
        let base = super::super::plan_schema();
        json!({"$defs":base["$defs"],"type":"object","title":"BlockedPlanRecovery",
            "properties":{"outcome":{"type":"string","enum":["FAIL","REPLAN"]},
            "rationale":{"type":"string"},"steps":base["properties"]["steps"]},
            "required":["outcome","rationale","steps"],"additionalProperties":false})
    });
    &SCHEMA
}

pub(in crate::app::work::native_plan) fn recovered(source: &Source, id: Uuid) -> bool {
    let state = &source.data[STATE];
    state["status"] == "replan"
        && state["blocked_work_id"] == json!(id)
        && state == &source.attempt_data[KEY]
}

pub(in crate::app::work::native_plan) use apply::restore;

pub(super) async fn reconcile(
    tx: &mut Tx<'_>,
    store: &InferenceStore,
    root: &Root,
    original: &Attempt,
    evidence: PlanningEvidence,
) -> Result<(), PlanPublishError> {
    let mut state = root.data[STATE].clone();
    let id = read_uuid(&state["attempt_id"])?;
    if state["publication"] != json!(evidence.attempt_id)
        || state["status"] != "planning"
        || original.data.get(KEY).is_some()
    {
        return Err(PlanPublishError::Conflict);
    }
    let attempt: Attempt = sqlx::query_as(
        "SELECT id,lease_token,attempt_number AS number,status,finished_at,data
         FROM public.work_attempts WHERE id=$1 AND work_id=$2 AND phase='PLAN' AND worker_id=$3
           AND data->'native_plan_recovery'=$4::jsonb FOR UPDATE",
    )
    .bind(id)
    .bind(root.id)
    .bind(WORKER)
    .bind(&state)
    .fetch_one(&mut **tx)
    .await?;
    if !attempt.active(root) {
        return Err(PlanPublishError::Forbidden);
    }
    let expiry = refresh_lease(tx, root, &attempt).await?;
    let proof = PlanningEvidence {
        work_id: root.id,
        attempt_id: id,
        lease_token: attempt.lease_token,
        run_id: read_uuid(&attempt.data["agent_run"]["request_run_id"])?,
        inference_id: read_uuid(&state["inference_id"])?,
    };
    let terminal = phase_terminal(
        store,
        tx,
        root,
        &attempt,
        proof,
        WorkStep::PlanningRecovery,
        expiry,
    )
    .await?;
    if terminal.is_none() && expiry.is_some() {
        return Ok(());
    }
    let cost = store.read_in(tx, proof.inference_id).await?.cost;
    if !valid_cost(cost) || !valid_cost(root.cost + cost) {
        return Err(PlanPublishError::Conflict);
    }
    if root.cancelled || root.status != "PLAN" {
        return fail_active(
            tx,
            root,
            &attempt,
            cost,
            "The recovery attempt was cancelled.",
        )
        .await;
    }
    let output = terminal.and_then(|(status, result)| {
        if expiry.is_some() && status == InferenceState::Completed && result.success {
            result.structured_output
        } else {
            None
        }
    });
    let successful = output.is_some();
    state["status"] = json!(if output.as_ref().is_some_and(|v| v["outcome"] == "FAIL") {
        "fail"
    } else {
        "failed"
    });
    if state["status"] == "failed" {
        state["error"] = json!(if successful {
            "Recovery repeated the blocked action or exceeded the authorized plan bounds."
        } else {
            "The planner could not complete its recovery decision."
        });
    }
    if let Some(output) = &output {
        state["rationale"] = json!(
            output["rationale"]
                .as_str()
                .unwrap_or("")
                .chars()
                .take(2000)
                .collect::<String>()
        );
    }
    sqlx::query("UPDATE public.work_attempts SET status=$2,cost=$3,finished_at=clock_timestamp(),retryable=false
        WHERE id=$1").bind(id).bind(if successful{"SUCCESS"}else{"ERROR"}).bind(cost).execute(&mut **tx).await?;
    sqlx::query(
        "UPDATE public.work SET lease_token=NULL,lease_expires_at=NULL,paused=true,cost=cost+$2,
        updated_at=clock_timestamp(),data=(data-'_agent_run_identity')||jsonb_build_object(
        'pause_reasons',$3::jsonb,'blocked_recovery',$4::jsonb) WHERE id=$1",
    )
    .bind(root.id)
    .bind(cost)
    .bind(json!([HOLD]))
    .bind(&state)
    .execute(&mut **tx)
    .await?;
    sqlx::query("UPDATE public.work_attempts SET data=data||jsonb_build_object('native_plan_recovery',$2::jsonb)
        WHERE id=$1").bind(original.id).bind(&state).execute(&mut **tx).await?;
    if let Some(output) = output {
        let parked = progress::verified_parked_in(store, tx, evidence).await?;
        apply::publish(tx, store, parked, state, output).await?;
    }
    crate::app::work::control::publish(tx, root.id).await?;
    Ok(())
}
