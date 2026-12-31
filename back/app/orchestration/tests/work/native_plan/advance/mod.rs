use std::time::Duration;

use sqlx::PgPool;
use tokio_util::sync::CancellationToken;

use crate::app::{
    inference::contracts::{AIResult, InferenceError},
    inference::worker,
    orchestration::work::native_text,
};

use super::*;

type TestResult<T> = Result<T, Box<dyn std::error::Error>>;

pub(in crate::app::orchestration::work::native_plan) async fn check_synthesis_reservation(
    pool: &PgPool,
    store: &InferenceStore,
    evidence: PlanningEvidence,
) -> TestResult<SynthesisStage> {
    let (leaf_id, inference) = settle_single_leaf(pool, store, evidence).await?;

    // A caller can abort its containing transaction after the transition.
    let mut tx = pool.begin().await?;
    reserve_synthesis_in(store, &mut tx, evidence)
        .await
        .expect("reserve after native leaf settlement")
        .expect("the leaf was settled");
    tx.rollback().await?;
    assert_eq!(parked(pool, evidence).await?, (0, 0.27, None));

    let mut tx = pool.begin().await?;
    sqlx::query("UPDATE public.work SET cancel_requested=true WHERE id=$1")
        .bind(evidence.work_id)
        .execute(&mut *tx)
        .await?;
    assert!(matches!(
        reserve_synthesis_in(store, &mut tx, evidence).await,
        Err(PlanPublishError::Forbidden)
    ));
    tx.rollback().await?;

    let mut tx = pool.begin().await?;
    sqlx::query("UPDATE public.work SET execution_result=jsonb_set(execution_result,'{result}','\"fabricated\"') WHERE id=$1")
        .bind(leaf_id)
        .execute(&mut *tx)
        .await?;
    assert!(matches!(
        reserve_synthesis_in(store, &mut tx, evidence).await,
        Err(PlanPublishError::Conflict)
    ));
    tx.rollback().await?;

    let mut tx = pool.begin().await?;
    sqlx::raw_sql(
        "CREATE FUNCTION pg_temp.reject_synthesis_receipt() RETURNS trigger LANGUAGE plpgsql
         AS $$ BEGIN
             IF NEW.data ? 'native_plan_synthesis' THEN
                 RAISE EXCEPTION 'synthetic synthesis receipt write failure';
             END IF;
             RETURN NEW;
         END $$;
         CREATE TRIGGER reject_synthesis_receipt BEFORE UPDATE ON public.work_attempts
           FOR EACH ROW EXECUTE FUNCTION pg_temp.reject_synthesis_receipt();",
    )
    .execute(&mut *tx)
    .await?;
    assert!(matches!(
        reserve_synthesis_in(store, &mut tx, evidence).await,
        Err(PlanPublishError::Database(sqlx::Error::Database(error))) if error.code().as_deref()==Some("P0001")
    ));
    let rolled_back: (i32, bool) = sqlx::query_as(
        "SELECT (t.plan->>'cursor')::integer, a.data ? $3
         FROM public.work t JOIN public.work_attempts a ON a.work_id=t.id
         WHERE t.id=$1 AND a.id=$2",
    )
    .bind(evidence.work_id)
    .bind(evidence.attempt_id)
    .bind(STAGE_KEY)
    .fetch_one(&mut *tx)
    .await?;
    assert_eq!(rolled_back, (0, false));
    tx.rollback().await?;

    let reserve = || async {
        let mut tx = pool.begin().await?;
        let stage = reserve_synthesis_in(store, &mut tx, evidence)
            .await
            .expect("reserve or replay synthesis")
            .expect("the leaf was settled");
        tx.commit().await?;
        Ok::<_, sqlx::Error>(stage)
    };
    let (left, right) = tokio::join!(reserve(), reserve());
    let stage = left?;
    assert_eq!(stage, right?);
    assert_eq!(stage.publication, evidence);
    assert_eq!(stage.leaf_id, leaf_id);
    assert_eq!(stage.leaf_inference_id, inference);
    assert_eq!(stage.aggregate, "### Step 1\nSynthetic first leaf");
    assert!((stage.leaf_cost - 0.076).abs() < 1e-12);
    assert_eq!(stage.parent_revision, stage.published_revision + 1);
    assert_ne!(stage.run_id, stage.leaf_run_id);
    let persisted = parked(pool, evidence).await?;
    assert_eq!((persisted.0, persisted.1), (1, 0.27));
    assert_eq!(persisted.2, Some(json!(stage)));

    let admitted: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT FROM public.work_attempts WHERE id=$1)
             OR EXISTS (SELECT FROM public.llm_inferences WHERE id=$2)",
    )
    .bind(stage.attempt_id)
    .bind(stage.inference_id)
    .fetch_one(pool)
    .await?;
    assert!(!admitted);

    let mut tx = pool.begin().await?;
    sqlx::query("UPDATE public.work SET revision=revision+1 WHERE id=$1")
        .bind(evidence.work_id)
        .execute(&mut *tx)
        .await?;
    assert!(matches!(
        reserve_synthesis_in(store, &mut tx, evidence).await,
        Err(PlanPublishError::Conflict)
    ));
    tx.rollback().await?;
    Ok(stage)
}

pub(in crate::app::orchestration::work::native_plan) async fn settled_stage(
    pool: &PgPool,
    store: &InferenceStore,
    evidence: PlanningEvidence,
) -> TestResult<SynthesisStage> {
    settle_single_leaf(pool, store, evidence).await?;
    let mut tx = pool.begin().await?;
    let stage = reserve_synthesis_in(store, &mut tx, evidence)
        .await
        .expect("reserve synthesis from exact settled leaf")
        .expect("the leaf was settled");
    tx.commit().await?;
    Ok(stage)
}

async fn settle_single_leaf(
    pool: &PgPool,
    store: &InferenceStore,
    evidence: PlanningEvidence,
) -> TestResult<(Uuid, Uuid)> {
    let (leaf_id, inference) = reserve_single_leaf(pool, store, evidence).await?;
    let shutdown = CancellationToken::new();
    let work_worker = tokio::spawn(native_text::serve(pool.clone(), None, shutdown.clone()));
    let inference_worker = tokio::spawn(worker::serve(pool.clone(), None, shutdown.clone()));
    let finished = wait_for_leaf(pool, leaf_id).await;
    shutdown.cancel();
    work_worker.await?;
    inference_worker.await?;
    assert_eq!(finished?, "SUCCESS");
    Ok((leaf_id, inference))
}

pub(in crate::app::orchestration::work::native_plan) async fn check_interrupted_leaf(
    pool: &PgPool,
    store: &InferenceStore,
    evidence: PlanningEvidence,
) -> TestResult<()> {
    let (leaf_id, inference) = reserve_single_leaf(pool, store, evidence).await?;
    let claim = store
        .claim(inference)
        .await?
        .expect("claim the planned leaf");
    let request = InferenceRequest::deserialize(claim.request)?;
    let mut result = AIResult::new(&request);
    result.fail(InferenceError::Cancelled);
    assert_eq!(
        store.finish(&claim.lease, &result, true).await?,
        InferenceState::Interrupted
    );
    let shutdown = CancellationToken::new();
    let work_worker = tokio::spawn(native_text::serve(pool.clone(), None, shutdown.clone()));
    let finished = wait_for_leaf(pool, leaf_id).await;
    shutdown.cancel();
    work_worker.await?;
    assert_eq!(finished?, "ERROR");

    let mut tx = pool.begin().await?;
    let source = lock_source(&mut tx, evidence)
        .await
        .expect("lock the parked root");
    let publication =
        super::super::parked_receipt(&source, evidence).expect("exact plan publication");
    let (prepared, _) = settled_plan(store, &mut tx, evidence, &source, None)
        .await
        .expect("resolve the frozen plan from its receipt");
    assert_eq!(children(&mut tx, evidence.work_id).await?, [leaf_id]);
    let leaf = terminal_leaf_in(
        store,
        &mut tx,
        &source,
        &publication,
        &prepared.leaves[0],
        0,
        LeafOutcome::Failed,
    )
    .await
    .expect("verify the Work's terminal ERROR receipt")
    .expect("the interrupted leaf was closed");
    assert_eq!(
        (leaf.work_id, leaf.inference_id, leaf.cost),
        (leaf_id, inference, 0.0)
    );
    assert!(matches!(
        reserve_synthesis_in(store, &mut tx, evidence).await,
        Ok(None)
    ));
    tx.commit().await?;
    assert_eq!(parked(pool, evidence).await?, (0, 0.27, None));
    Ok(())
}

async fn reserve_single_leaf(
    pool: &PgPool,
    store: &InferenceStore,
    evidence: PlanningEvidence,
) -> TestResult<(Uuid, Uuid)> {
    let mut tx = pool.begin().await?;
    let leaves = super::super::publish_in(store, &mut tx, evidence)
        .await
        .expect("publish a single native leaf");
    let [leaf_id] = leaves.as_slice() else {
        panic!("expected one leaf")
    };
    let inference = super::super::activate::reserve_first_in(store, &mut tx, evidence, None)
        .await
        .expect("reserve the exact native leaf");
    tx.commit().await?;

    let mut tx = pool.begin().await?;
    assert!(matches!(
        reserve_synthesis_in(store, &mut tx, evidence).await,
        Ok(None)
    ));
    tx.commit().await?;
    assert_eq!(parked(pool, evidence).await?, (0, 0.27, None));
    Ok((*leaf_id, inference))
}

async fn wait_for_leaf(pool: &PgPool, leaf_id: Uuid) -> TestResult<String> {
    Ok(tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            let settled: Option<String> = sqlx::query_scalar(
                "SELECT status::text FROM public.work WHERE id=$1 AND lease_token IS NULL",
            )
            .bind(leaf_id)
            .fetch_optional(pool)
            .await?;
            if let Some(settled) = settled {
                return Ok::<_, sqlx::Error>(settled);
            }
            tokio::time::sleep(Duration::from_millis(75)).await;
        }
    })
    .await??)
}

async fn parked(
    pool: &PgPool,
    evidence: PlanningEvidence,
) -> TestResult<(i32, f64, Option<Value>)> {
    Ok(sqlx::query_as(
        "SELECT (t.plan->>'cursor')::integer,t.cost,a.data->$4
         FROM public.work t JOIN public.work_attempts a ON a.work_id=t.id
         WHERE t.id=$1 AND t.lease_owner=$3 AND t.status='PLAN' AND t.paused
           AND t.data->'pause_reasons'='[\"native_plan_review\"]' AND t.lease_token IS NULL AND a.id=$2",
    )
    .bind(evidence.work_id)
    .bind(evidence.attempt_id)
    .bind(WORKER)
    .bind(STAGE_KEY)
    .fetch_one(pool)
    .await?)
}
