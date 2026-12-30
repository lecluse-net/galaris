//! Reserve a single frozen candidate or judgment. The run lock serializes
//! control, publication and recovery. No database lock survives inference.
use super::{ClaimResult, LEASE_SECONDS, RunClaim, access, candidate, publication};
use crate::app::lab::catalogue;
use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool};
use std::sync::LazyLock;
use uuid::Uuid;

#[cfg(test)]
#[path = "../tests/worker/claims/mod.rs"]
mod tests;

#[derive(sqlx::FromRow)]
struct Run {
    id: Uuid,
    mechanism: String,
    phase: String,
    llm_id: Option<i32>,
    judge_llm_id: Option<i32>,
    created_by: Option<i32>,
    configuration_snapshot: Value,
    llm_snapshot: Value,
    judge_llm_snapshot: Value,
    requester_action: Option<String>,
    requester_agent_id: Option<i32>,
    cancel_requested: bool,
    exhausted: bool,
}

pub(super) async fn claim_next_run(
    pool: &PgPool,
    only: Option<Uuid>,
) -> Result<ClaimResult, sqlx::Error> {
    // Eligibility depends on the worker, not the current provider catalogue.
    // If a model disappears or changes capabilities after launch, binding
    // validation must record a failed candidate so the run can terminate.
    static SUPPORTED: LazyLock<Vec<&str>> = LazyLock::new(|| {
        catalogue::REGISTRY
            .iter()
            .filter_map(|m| m["key"].as_str())
            .filter(|key| candidate::supports(key, false) || candidate::supports(key, true))
            .collect()
    });
    let mut tx = pool.begin().await?;
    let run = sqlx::query_as::<_, Run>(
        "SELECT r.id,d.mechanism,r.phase,r.llm_id,r.judge_llm_id,r.created_by,
                r.configuration_snapshot,r.llm_snapshot,r.judge_llm_snapshot,
                r.requester_action,r.requester_agent_id,r.cancel_requested,
                r.max_cost IS NOT NULL AND r.candidate_cost+r.judge_cost>=r.max_cost AS exhausted
         FROM public.lab_evaluation_runs r
         JOIN public.lab_evaluation_datasets d ON d.id=r.dataset_id
         WHERE ($1::uuid IS NULL OR r.id=$1)
           AND r.deleted_at IS NULL AND d.deleted_at IS NULL
           AND (r.cancel_requested OR d.mechanism=ANY($2))
           AND r.status IN ('queued','running')
           AND (r.lease_expires_at IS NULL OR r.lease_expires_at<=now())
         ORDER BY r.created_at LIMIT 1 FOR UPDATE OF r,d SKIP LOCKED",
    )
    .bind(only)
    .bind(SUPPORTED.as_slice())
    .fetch_optional(&mut *tx)
    .await?;
    let idle = ClaimResult::default();
    let Some(run) = run else {
        tx.rollback().await?;
        return Ok(idle);
    };
    let revoked = if let Some(action) = run.requester_action.as_deref() {
        !access::authorized(&mut tx, run.requester_agent_id, action).await?
    } else {
        false
    };
    let stop = if revoked {
        Some("authorization_revoked")
    } else if run.cancel_requested {
        None
    } else if access::budget_blocked(&mut tx, run.id).await? {
        // An expired lease must not regain authority during the budget pause.
        sqlx::query(
            "UPDATE public.lab_evaluation_runs SET lease_token=NULL,
                     lease_expires_at=clock_timestamp()+interval '60 seconds',updated_at=now()
                     WHERE id=$1",
        )
        .bind(run.id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        return Ok(idle);
    } else {
        run.exhausted.then_some("budget_exhausted")
    };
    if run.cancel_requested || stop.is_some() {
        publication::finish_run(&mut tx, run.id, stop).await?;
        tx.commit().await?;
        return Ok(ClaimResult {
            processed: 1,
            work: None,
        });
    }

    // A case may have lost its live foreign key. Its frozen identifier and
    // repetition remain the durable identity of a completed candidate.
    let case_snapshot = if run.phase == "execution" {
        sqlx::query_scalar::<_, Value>(
            "SELECT item FROM public.lab_evaluation_runs r
             CROSS JOIN LATERAL jsonb_array_elements(r.case_snapshots) WITH ORDINALITY AS s(item,pos)
             WHERE r.id=$1 AND NOT EXISTS (
                 SELECT FROM public.lab_evaluation_run_cases c
                 WHERE c.run_id=r.id AND c.deleted_at IS NULL AND c.case_snapshot->>'id'=item->>'id'
                   AND c.repetition=coalesce((item->>'repetition')::int,1)
             ) ORDER BY pos LIMIT 1",
        )
        .bind(run.id)
        .fetch_optional(&mut *tx)
        .await?
    } else {
        None
    };
    let mut work = RunClaim {
        run_id: run.id,
        token: Uuid::new_v4(),
        mechanism: run.mechanism,
        llm_id: run.llm_id,
        judge_llm_id: run.judge_llm_id,
        created_by: run.created_by,
        configuration_snapshot: run.configuration_snapshot,
        case_snapshot,
        phase: run.phase,
        llm_snapshot: Some(run.llm_snapshot),
        ..Default::default()
    };
    if work.case_snapshot.is_none() {
        judgment(&mut tx, &mut work, run.judge_llm_snapshot).await?;
    }
    sqlx::query(
        "UPDATE public.lab_evaluation_runs SET status='running',phase=$2,
                 started_at=coalesce(started_at,now()),lease_token=$3,updated_at=now(),
                 lease_expires_at=clock_timestamp()+$4::integer*interval '1 second'
                 WHERE id=$1",
    )
    .bind(work.run_id)
    .bind(&work.phase)
    .bind(work.token)
    .bind(LEASE_SECONDS)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(ClaimResult {
        processed: 1,
        work: Some(work),
    })
}

#[derive(sqlx::FromRow)]
struct Candidate {
    id: Uuid,
    case_snapshot: Value,
    actual_output: Option<Value>,
    error: Option<String>,
    checks: Value,
}

async fn judgment(
    db: &mut PgConnection,
    work: &mut RunClaim,
    model: Value,
) -> Result<(), sqlx::Error> {
    // Taking over an expired lease must not rewrite a running campaign or
    // reopen a finished one. Only the first claim changes the queued state.
    let campaign = sqlx::query_as::<_, (Uuid, Option<i32>, Value, bool)>(
        "WITH latest AS (
             SELECT id,judge_llm_id,configuration,status
             FROM public.lab_judgment_campaigns
             WHERE run_id=$1 AND deleted_at IS NULL ORDER BY sequence DESC LIMIT 1 FOR UPDATE
         ), started AS (
             UPDATE public.lab_judgment_campaigns c SET status='running',updated_at=now()
             FROM latest l WHERE c.id=l.id AND l.status='queued'
         )
         SELECT id,judge_llm_id,configuration,status IN ('queued','running') FROM latest",
    )
    .bind(work.run_id)
    .fetch_optional(&mut *db)
    .await?;
    let (campaign, judge, config) = if let Some((id, judge, config, active)) = campaign {
        if !active {
            return Ok(());
        }
        (id, judge, config)
    } else {
        let frozen = &work.configuration_snapshot;
        let rubric = frozen
            .get("rubric")
            .filter(|v| v.as_object().is_some_and(|o| !o.is_empty()))
            .or_else(|| catalogue::mechanism(&work.mechanism)?.get("rubric"))
            .ok_or(sqlx::Error::RowNotFound)?;
        let config = json!({"model":model,"rubric":rubric,"pass_threshold":75,
                          "reasoning_effort":frozen["judge_reasoning_effort"]});
        let id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO public.lab_judgment_campaigns
                     (id,run_id,judge_llm_id,configuration,status,sequence)
                     SELECT $1,$2,$3,$4,'running',coalesce(max(sequence),0)+1
                     FROM public.lab_judgment_campaigns WHERE run_id=$2",
        )
        .bind(id)
        .bind(work.run_id)
        .bind(work.judge_llm_id)
        .bind(&config)
        .execute(&mut *db)
        .await?;
        (id, work.judge_llm_id, config)
    };
    work.phase = "judgment".into();
    work.campaign_id = Some(campaign);
    work.judge_llm_id = judge;
    work.judgment_configuration = Some(config);
    let next = sqlx::query_as::<_, Candidate>(
        "SELECT c.id,c.case_snapshot,c.actual_output,c.error,
                coalesce(c.score_details->'checks','[]'::jsonb) AS checks
         FROM public.lab_evaluation_run_cases c
         WHERE run_id=$1 AND c.deleted_at IS NULL AND NOT EXISTS (
             SELECT FROM public.lab_judgment_results j
             WHERE j.campaign_id=$2 AND j.result_id=c.id AND j.deleted_at IS NULL
         ) ORDER BY c.created_at LIMIT 1",
    )
    .bind(work.run_id)
    .bind(campaign)
    .fetch_optional(db)
    .await?;
    if let Some(result) = next {
        work.result_id = Some(result.id);
        work.case_snapshot = Some(result.case_snapshot);
        work.actual_output = result.actual_output.filter(|value| !value.is_null());
        work.candidate_error = result.error;
        work.candidate_checks = Some(result.checks);
    }
    Ok(())
}
