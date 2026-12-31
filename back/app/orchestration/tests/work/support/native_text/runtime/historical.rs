//! Pre-migration queue entries for the real Work and inference workers.
//! These fixtures also cover persisted Rig turns from earlier releases.

use super::super::{
    ExecutionStart, ExplicitStart, deterministic_dispatch, persist_claim, persist_execution,
    plain_objective,
};
use super::*;
use crate::app::harnesses::DriverPolicy;
use crate::app::dispatch::{DispatchSelection, WorkConstraints, work_dispatch};

/// Rebuild the old deterministic CREATE receipt and its paired, queued
/// execution. Only a fresh synthetic draft can be converted into a fixture.
pub(in crate::app::orchestration::work) async fn forced(pool: &PgPool, id: Uuid) {
    legacy_turn(pool, id, Some(Effort::Standard)).await;
}

pub(in crate::app::orchestration::work) async fn legacy_turn(pool: &PgPool, id: Uuid, effort: Option<Effort>) {
    let mut tx = pool.begin().await.unwrap();
    let (agent, owner, objective, media): (i32, i32, String, String) = sqlx::query_as(
        "UPDATE public.work SET forced_effort=$2,data=data-'native_initial'
         WHERE id=$1 AND status='CREATE' AND attempt_count=0 AND forced_route='EXEC'
           AND (forced_effort IS NULL OR forced_effort=$2) AND requester_user_id=created_by AND NOT ai
           AND data ? 'native_initial' AND current_database()='rust_test'
         RETURNING agent_id,requester_user_id,objective,objective_media_type",
    )
    .bind(id)
    .bind(effort.map(effort_code))
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let objective = plain_objective(&objective, &media).unwrap();
    let target = catalog::resolve_execution(&mut tx, agent, owner, effort.unwrap_or(Effort::Standard), None, None)
        .await
        .unwrap();
    let policy = DriverPolicy::for_driver(Some("internal")).unwrap();
    let selection = work_dispatch(
        policy,
        WorkConstraints {
            forced_route: Some("EXEC"),
            forced_effort: effort.map(effort_code),
            current_message: &objective,
            language: "en",
            ..WorkConstraints::default()
        },
    )
    .unwrap();
    let (run, request) = text_turn(&target, id, agent, 0.0, objective, "en");
    let decision = match selection {
        DispatchSelection::Deterministic { decision, .. } => decision,
        DispatchSelection::Infer(choices) => {
            super::super::reserve_dispatch_in(
                &InferenceStore::new(pool.clone()), &mut tx, run, request,
                super::super::DispatchStart {
                    profile: target.profile, executor_driver: WorkDriver::Internal,
                    contact_infos: vec![], choices, language: Language::En,
                    requester: owner, actor_id: owner, reasoning_override: None,
                    chat_link: None, encryption: None,
                },
            ).await.unwrap();
            tx.commit().await.unwrap();
            return;
        }
    };
    let lease = Uuid::new_v4();
    persist_claim(
        &mut tx,
        &run,
        lease,
        owner,
        ExplicitStart {
            effort: effort.unwrap(),
            chat_link: None,
            text_only: false,
        },
        &deterministic_dispatch(&decision, "internal", policy, &[]),
    )
    .await
    .unwrap();
    execution::submit_in(
        &InferenceStore::new(pool.clone()),
        &mut tx,
        run.inference_id,
        &request,
        &run.claim,
        lease,
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

/// The normal dispatcher has made and recorded a real decision. Install the
/// historical Rig successor before starting the Work reconciliation loop.
pub(in crate::app::orchestration::work) async fn dispatched(pool: &PgPool, id: Uuid) {
    install(pool, id, None).await;
}

pub(crate) async fn install(pool: &PgPool, id: Uuid, key: Option<&Encryption>) {
    let store = InferenceStore::new(pool.clone());
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let ready: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT FROM public.work_attempts a JOIN public.llm_inferences i
                   ON a.data#>'{native_text,inference_id}'=to_jsonb(i.id)
                 WHERE a.work_id=$1 AND a.phase='CREATE' AND a.status='CLAIMED'
                   AND i.status='completed' AND current_database()='rust_test')",
            )
            .bind(id)
            .fetch_one(pool)
            .await
            .unwrap();
            if ready {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("completed dispatch before the historical handoff");

    let mut tx = pool.begin().await.unwrap();
    // The inference worker can still hold the Work row after recording its
    // result. Lock the root before the attempt so lock_owned's SKIP LOCKED
    // cannot mistake that short overlap for a missing historical claim.
    sqlx::query("SELECT id FROM public.work WHERE id=$1 AND status='CREATE' FOR NO KEY UPDATE")
        .bind(id)
        .fetch_one(&mut *tx)
        .await
        .expect("lock the synthetic Work before changing its queued successor");
    let work = lock_owned(&mut tx, id).await.unwrap().unwrap();
    let mut run = work.run().unwrap();
    let result = execution::record_outcome(&store, &mut tx, run.inference_id, work.lease_token)
        .await
        .unwrap()
        .unwrap();
    run.restore_dispatch(&mut tx, id).await.unwrap();
    let mut dispatch = run.dispatch.clone().unwrap();
    // Reconstruct the frozen successor from before the Claude handoff.
    dispatch.executor_claim.driver = WorkDriver::Internal;
    dispatch.executor.parameters.temperature = Some(0.0);
    let (projection, error) =
        dispatch_projection(&run, &dispatch, &result, work.lease_token, None, work.chat_work);
    assert_eq!(error, None);
    let mut projection = projection.unwrap();
    assert_eq!(projection["decision"]["effort"], "standard");
    crate::app::orchestration::work::result_content::compact(&mut tx, id, run.inference_id, &mut projection)
        .await
        .unwrap();
    if work.chat_work {
        let target = catalog::resolve_execution(&mut tx, work.agent_id, work.requester_user_id.unwrap(),
            Effort::Standard, None, key).await.unwrap();
        handoff_dispatch(&mut tx, &store, &work, &dispatch, result.cost, result.cost,
            &projection, target).await.unwrap();
        tx.commit().await.unwrap();
        return;
    }
    close_attempt(&mut tx, &work, "SUCCESS", result.cost, None)
        .await
        .unwrap();
    let changed = sqlx::query(
        "UPDATE public.work SET status='DISPATCH',effort='standard',dispatch_result=$2,cost=$3,
             lease_token=NULL,lease_expires_at=NULL,
             data=data||jsonb_build_object('language',$2::jsonb#>>'{decision,language}')
         WHERE id=$1 AND lease_token=$4 AND status='CREATE' AND attempt_count=1",
    )
    .bind(id)
    .bind(&projection)
    .bind(result.cost)
    .bind(work.lease_token)
    .execute(&mut *tx)
    .await
    .unwrap();
    assert_eq!(changed.rows_affected(), 1);
    let next = NativeRun {
        inference_id: dispatch.executor_id,
        claim: dispatch.executor_claim.clone(),
        base_cost: result.cost,
        dispatch: None,
    };
    let lease = Uuid::new_v4();
    persist_execution(
        &mut tx,
        &next,
        lease,
        work.requester_user_id.unwrap(),
        ExecutionStart::LegacyDispatched,
    )
    .await
    .unwrap();
    execution::submit_in(
        &store,
        &mut tx,
        next.inference_id,
        &dispatch.executor,
        &next.claim,
        lease,
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

/// Seed an already admitted external attempt, so the real worker and control
/// APIs can still exercise recovery after new submissions switch to Claude.
pub(in crate::app::orchestration::work) async fn external_turn(
    pool: &PgPool, key: &Encryption, agent: i32, owner: i32, role: i32, forced: bool,
) -> Result<Uuid, LaunchError> {
    use super::super::external;
    let mut tx = pool.begin().await?;
    let id = Uuid::new_v4();
    let route = forced.then_some("EXEC");
    let effort = forced.then_some("standard");
    let objective = "<p>Answer a synthetic question.</p>";
    let scope = crate::app::orchestration::work::native_create::draft_scope(id, objective, 1);
    sqlx::query("INSERT INTO work(id,label,objective,objective_media_type,status,paused,ai,cost,effort,
        forced_route,forced_effort,agent_id,requester_user_id,created_by,updated_by,lease_owner,data)
        SELECT $1,'Historical external Work',$2,'text/html','CREATE',false,false,0,'standard',
         $3,$4,$5,$6,$6,$6,$7,$8 WHERE current_database()='rust_test'")
        .bind(id).bind(objective).bind(route).bind(effort).bind(agent).bind(owner).bind(NATIVE_OWNER)
        .bind(json!({"language":"en","_original_demand":objective,"execution_scope":scope}))
        .execute(&mut *tx).await?;
    external::launch(&mut tx, &InferenceStore::new(pool.clone()), id,
        external::Context { agent_api:false, agent, owner, requester:owner, actor:owner,
            role:Some(role), chat_link:None },
        WorkConstraints { forced_route:route, forced_effort:effort, current_message:"Answer a synthetic question.",
            language:"en", ..WorkConstraints::default() }, &[], Some(key), None).await?;
    tx.commit().await?;
    Ok(id)
}
