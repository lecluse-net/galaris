//! Pre-migration queue entries for the real Work and inference workers.
//! A new HTTP launch may no longer select Rig for an agentic EXEC.

use super::super::{
    ExecutionStart, ExplicitStart, deterministic_dispatch, persist_claim, persist_execution,
    plain_objective,
};
use super::*;
use crate::app::dispatch::{DispatchSelection, DriverPolicy, WorkConstraints, work_dispatch};

/// Rebuild the old deterministic CREATE receipt and its paired, queued
/// execution. Only a fresh synthetic draft can be converted into a fixture.
pub(in crate::app::work) async fn forced(pool: &PgPool, id: Uuid) {
    let mut tx = pool.begin().await.unwrap();
    let (agent, owner, objective, media): (i32, i32, String, String) = sqlx::query_as(
        "UPDATE public.work SET forced_effort='standard',data=data-'native_initial'
         WHERE id=$1 AND status='CREATE' AND attempt_count=0 AND forced_route='EXEC'
           AND forced_effort IS NULL AND requester_user_id=created_by AND NOT ai
           AND data ? 'native_initial' AND current_database()='rust_test'
         RETURNING agent_id,requester_user_id,objective,objective_media_type",
    )
    .bind(id)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let objective = plain_objective(&objective, &media).unwrap();
    let target = catalog::resolve_execution(&mut tx, agent, owner, Effort::Standard, None, None)
        .await
        .unwrap();
    let policy = DriverPolicy::for_driver(Some("internal")).unwrap();
    let DispatchSelection::Deterministic { decision, .. } = work_dispatch(
        policy,
        WorkConstraints {
            forced_route: Some("EXEC"),
            forced_effort: Some("standard"),
            current_message: &objective,
            language: "en",
            ..WorkConstraints::default()
        },
    )
    .unwrap() else {
        panic!("one historical execution choice");
    };
    let (run, request) = text_turn(&target, id, agent, 0.0, objective, "en");
    let lease = Uuid::new_v4();
    persist_claim(
        &mut tx,
        &run,
        lease,
        owner,
        ExplicitStart {
            effort: Effort::Standard,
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
pub(in crate::app::work) async fn dispatched(pool: &PgPool, id: Uuid) {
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
    // Historical CREATE attempts froze Rig as the successor as well. Keep
    // this identity consistent with the eventual claim before sealing CREATE.
    let frozen = sqlx::query(
        "UPDATE public.work_attempts SET data=jsonb_set(data,
             '{native_text,dispatch,executor_claim,driver}',to_jsonb('internal'::text),false)
         WHERE work_id=$1 AND phase='CREATE' AND status='CLAIMED' AND attempt_number=1
           AND data#>>'{native_text,dispatch,executor_claim,driver}'='claude_embedded'",
    )
    .bind(id)
    .execute(&mut *tx)
    .await
    .unwrap();
    assert_eq!(frozen.rows_affected(), 1);
    let work = lock_owned(&mut tx, id).await.unwrap().unwrap();
    let mut run = work.run().unwrap();
    let result = execution::record_outcome(&store, &mut tx, run.inference_id, work.lease_token)
        .await
        .unwrap()
        .unwrap();
    run.restore_dispatch(&mut tx, id).await.unwrap();
    let dispatch = run.dispatch.as_ref().unwrap();
    let (projection, error) =
        dispatch_projection(&run, dispatch, &result, work.lease_token, None, false);
    assert_eq!(error, None);
    let mut projection = projection.unwrap();
    assert_eq!(projection["decision"]["effort"], "standard");
    crate::app::work::result_content::compact(&mut tx, id, run.inference_id, &mut projection)
        .await
        .unwrap();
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
