use std::time::Duration;

use sqlx::PgPool;
use tokio_util::sync::CancellationToken;

use crate::app::{
    harness::contracts::{InferenceError, InferenceRequest},
    llm::{
        store::{CallAccounting, CallAdmission},
        worker,
    },
};

use super::{
    super::{MAX_PUBLISHED_LEAVES, synthesis::start_synthesis_in},
    *,
};

type TestResult<T> = Result<T, Box<dyn std::error::Error>>;

#[test]
fn chat_archive_markers_preserve_the_link_and_nullable_role() {
    let work_link = Uuid::from_u128(31);
    assert!(matches!(archived_chat_markers(&json!({})), Ok(None)));
    let raw = json!({"native_chat_work_link":work_link,"native_chat_work_role_id":null});
    let (link, role) = archived_chat_markers(&raw)
        .expect("parse the canonical archive")
        .expect("preserve the exact pair");
    assert_eq!(link, &json!(work_link));
    assert!(role.is_null());

    for malformed in [
        json!({"native_chat_work_link":work_link}),
        json!({"native_chat_work_role_id":null}),
        json!({"native_chat_work_link":Uuid::nil(),"native_chat_work_role_id":null}),
        json!({"native_chat_work_link":work_link,"native_chat_work_role_id":"12"}),
        json!({"native_chat_work_link":work_link,"native_chat_work_role_id":0}),
    ] {
        assert!(matches!(
            archived_chat_markers(&malformed),
            Err(PlanPublishError::Forbidden)
        ));
    }
    let with_role = json!({"native_chat_work_link":work_link,"native_chat_work_role_id":12});
    assert_eq!(
        archived_chat_markers(&with_role).expect("valid role"),
        Some((
            &with_role["native_chat_work_link"],
            &with_role["native_chat_work_role_id"]
        ))
    );
}

#[test]
fn sequence_projection_keeps_published_order_and_all_costs() {
    let id = Uuid::from_u128;
    let original = json!({
        "schema_version":"galaris.native-task-plan-synthesis/v1",
        "publication":{"work_id":id(1),"attempt_id":id(2),"run_id":id(3),"lease_token":id(4),"inference_id":id(5)},
        "published_revision":2,"parent_revision":3,
        "leaf_id":id(6),"leaf_attempt_id":id(7),"leaf_run_id":id(8),"leaf_inference_id":id(9),"leaf_lease_token":id(10),
        "attempt_id":id(11),"run_id":id(12),"inference_id":id(13),"lease_token":id(14),
        "aggregate":"### First\nReport 1","leaf_cost":0.125,"base_cost":0.25,
        "execution_scope":{},"default_language":"en",
    });
    let v1: SynthesisStage =
        serde_json::from_value(original.clone()).expect("decode persisted v1 stage");
    v1.validate_shape().expect("validate persisted v1 stage");
    assert_eq!(json!(v1), original);

    let mut extended = original;
    extended["schema_version"] = json!("galaris.native-task-plan-synthesis/v2");
    extended["parent_revision"] = json!(4);
    extended["aggregate"] = json!("### First\nReport 1\n\n### Second\nReport 2");
    extended["following_leaf"] = json!({
        "work_id":id(15),"attempt_id":id(16),"run_id":id(17),"inference_id":id(18),"lease_token":id(19),"cost":0.25,
    });
    let v2: SynthesisStage = serde_json::from_value(extended.clone()).expect("decode v2 stage");
    v2.validate_shape().expect("validate v2 stage");
    assert_eq!(json!(v2), extended);
    let mut progress = json!({"completed":[
        {"leaf_id":id(6),"attempt_id":id(7),"run_id":id(8),"inference_id":id(9),"lease_token":id(10)},
        {"leaf_id":id(15),"attempt_id":id(16),"run_id":id(17),"inference_id":id(18),"lease_token":id(19)},
    ]});
    assert!(v1.matches_archived_progress(&Value::Null));
    assert!(v2.matches_archived_progress(&progress));
    progress["completed"][1]["inference_id"] = json!(id(9));
    assert!(!v2.matches_archived_progress(&progress));
    let projected = result_projection_from_text(&v2, "Objective", v2.aggregate.clone(), 0.125)
        .expect("project complete plan");
    assert_eq!(v2.leaf_count(), 2);
    assert_eq!(projected.total_cost, 0.75);
    assert_eq!(projected.attempt_cost, 0.5);
    assert_eq!(projected.execution_result["result"], v2.aggregate);
    assert_eq!(
        projected.execution_result["metadata"]["child_work_ids"],
        json!([id(6), id(15)])
    );

    extended["following_leaf"]["work_id"] = json!(id(6));
    let duplicate: SynthesisStage =
        serde_json::from_value(extended.clone()).expect("decode altered stage");
    assert!(matches!(
        duplicate.validate_shape(),
        Err(PlanPublishError::Conflict)
    ));

    let second = json!({
        "work_id":id(15),"attempt_id":id(16),"run_id":id(17),"inference_id":id(18),"lease_token":id(19),"cost":0.25,
    });
    let following = |key: u128, cost: f64| {
        json!({
            "work_id":id(key),"attempt_id":id(key+1),"run_id":id(key+2),"inference_id":id(key+3),"lease_token":id(key+4),"cost":cost,
        })
    };
    let mut third = extended;
    third
        .as_object_mut()
        .expect("stage object")
        .remove("following_leaf");
    third["schema_version"] = json!("galaris.native-task-plan-synthesis/v3");
    third["parent_revision"] = json!(5);
    third["aggregate"] =
        json!("### First\nReport 1\n\n### Second\nReport 2\n\n### Third\nReport 3");
    third["remaining_leaves"] = json!([second, following(20, 0.5)]);
    let v3: SynthesisStage = serde_json::from_value(third.clone()).expect("decode v3 stage");
    v3.validate_shape().expect("validate v3 stage");
    assert_eq!(json!(v3), third);
    assert_eq!(v3.leaf_count(), 3);
    assert_eq!(v3.child_cost(), 0.875);
    let final_projection =
        result_projection_from_text(&v3, "Objective", v3.aggregate.clone(), 0.125)
            .expect("project complete three-leaf plan");
    assert_eq!(final_projection.total_cost, 1.25);
    assert_eq!(
        final_projection.execution_result["metadata"]["child_work_ids"],
        json!([id(6), id(15), id(20)])
    );
    progress["completed"][1]["inference_id"] = json!(id(18));
    progress["completed"].as_array_mut().expect("completed receipts").push(json!({
        "leaf_id":id(20),"attempt_id":id(21),"run_id":id(22),"inference_id":id(23),"lease_token":id(24),
    }));
    assert!(v3.matches_archived_progress(&progress));
    progress["completed"]
        .as_array_mut()
        .expect("completed receipts")
        .swap(1, 2);
    assert!(!v3.matches_archived_progress(&progress));

    let mut invalid = third.clone();
    invalid["remaining_leaves"][1]["inference_id"] = json!(id(18));
    let duplicate: SynthesisStage =
        serde_json::from_value(invalid).expect("decode repeated receipt");
    assert!(matches!(
        duplicate.validate_shape(),
        Err(PlanPublishError::Conflict)
    ));

    third["remaining_leaves"] = json!(
        (1..MAX_PUBLISHED_LEAVES)
            .map(|ordinal| following(1000 + ordinal as u128 * 5, 0.0))
            .collect::<Vec<_>>()
    );
    third["parent_revision"] = json!(2 + MAX_PUBLISHED_LEAVES);
    let maximum: SynthesisStage =
        serde_json::from_value(third.clone()).expect("decode ceiling stage");
    maximum.validate_shape().expect("accept shared ceiling");
    third["remaining_leaves"]
        .as_array_mut()
        .expect("remaining receipts")
        .push(following(1000 + MAX_PUBLISHED_LEAVES as u128 * 5, 0.0));
    third["parent_revision"] = json!(3 + MAX_PUBLISHED_LEAVES);
    let oversized: SynthesisStage =
        serde_json::from_value(third).expect("decode stage beyond ceiling");
    assert!(matches!(
        oversized.validate_shape(),
        Err(PlanPublishError::Conflict)
    ));
}

pub(in crate::app::work::native_plan) async fn check_synthesis_completion(
    pool: &PgPool,
    store: &InferenceStore,
    stage: &SynthesisStage,
    expected: InferenceState,
) -> TestResult<()> {
    let mut tx = pool.begin().await?;
    let id = start_synthesis_in(store, &mut tx, stage, None)
        .await
        .expect("start under the exact frozen reservation");
    assert_eq!(id, stage.inference_id);
    assert_eq!(
        finish_parent_in(store, &mut tx, stage)
            .await
            .expect("read pending"),
        ParentSettlement::Pending,
    );
    tx.commit().await?;

    let synthesis_spend = match expected {
        InferenceState::Completed => {
            let shutdown = CancellationToken::new();
            let inference_worker =
                tokio::spawn(worker::serve(pool.clone(), None, shutdown.clone()));
            let finished = tokio::time::timeout(Duration::from_secs(8), async {
                loop {
                    let state = store.read(id).await?;
                    if state.status.is_terminal() {
                        return Ok::<_, crate::app::llm::store::StoreError>(state);
                    }
                    tokio::time::sleep(Duration::from_millis(75)).await;
                }
            })
            .await;
            shutdown.cancel();
            inference_worker.await?;
            let snapshot = finished??;
            assert_eq!(snapshot.status, expected);
            assert!((snapshot.cost - 0.076).abs() < 1e-12);
            snapshot.cost
        }
        InferenceState::Failed | InferenceState::Interrupted => {
            settle_non_success(pool, store, stage, expected).await?;
            0.0
        }
        _ => unreachable!("invalid synthetic synthesis outcome"),
    };

    let mut tx = pool.begin().await?;
    sqlx::query("UPDATE public.work SET cancel_requested=true WHERE id=$1")
        .bind(stage.publication.work_id)
        .execute(&mut *tx)
        .await?;
    assert!(matches!(
        finish_parent_in(store, &mut tx, stage).await,
        Err(PlanPublishError::Forbidden)
    ));
    tx.rollback().await?;

    if expected == InferenceState::Interrupted {
        let mut tx = pool.begin().await?;
        assert_eq!(
            finish_parent_in(store, &mut tx, stage)
                .await
                .expect("read interruption"),
            ParentSettlement::Interrupted
        );
        tx.commit().await?;
        let status: (String, bool) = sqlx::query_as(
            "SELECT status::text,execution_result IS NULL FROM public.work WHERE id=$1",
        )
        .bind(stage.publication.work_id)
        .fetch_one(pool)
        .await?;
        assert_eq!(status, ("PLAN".into(), true));
        return Ok(());
    }

    let mut tx = pool.begin().await?;
    sqlx::query(
        "UPDATE public.llm_inference_attempts SET completed_at=clock_timestamp()+interval '1 hour'
         WHERE inference_id=$1",
    )
    .bind(id)
    .execute(&mut *tx)
    .await?;
    assert_eq!(
        finish_parent_in(store, &mut tx, stage)
            .await
            .expect("check result cutoff"),
        ParentSettlement::Pending
    );
    tx.rollback().await?;

    let finish = || async {
        let mut tx = pool.begin().await?;
        let result = finish_parent_in(store, &mut tx, stage)
            .await
            .expect("publish or replay parent result");
        tx.commit().await?;
        Ok::<_, sqlx::Error>(result)
    };
    let (left, right) = tokio::join!(finish(), finish());
    assert_eq!(left?, ParentSettlement::Completed);
    assert_eq!(right?, ParentSettlement::Completed);
    let settled: (String, bool, f64, Value, Value, String, f64) = sqlx::query_as(
        "SELECT t.status::text,t.lease_token IS NULL AND t.lease_expires_at IS NULL AND t.lease_owner IS NULL,
                t.cost,t.plan,t.execution_result,a.status,a.cost
         FROM public.work t JOIN public.work_attempts a ON a.work_id=t.id
         WHERE t.id=$1 AND a.id=$2 AND a.finished_at IS NOT NULL",
    )
    .bind(stage.publication.work_id)
    .bind(stage.attempt_id)
    .fetch_one(pool)
    .await?;
    let expected_text = if expected == InferenceState::Completed {
        "Synthesized final text"
    } else {
        &stage.aggregate
    };
    assert_eq!(settled.0, "SUCCESS");
    assert!(settled.1);
    assert!((settled.2 - stage.base_cost - stage.leaf_cost - synthesis_spend).abs() < 1e-12);
    assert_eq!(settled.3["cursor"], 1);
    assert_eq!(settled.3["accounted_child_cost"], json!(stage.leaf_cost));
    assert_eq!(settled.4["result"], expected_text);
    assert_eq!(settled.4["prompt"], "<p>Synthetic demand</p>");
    assert_eq!(
        settled.4["metadata"]["child_work_ids"],
        json!([stage.leaf_id])
    );
    assert_eq!(settled.5, "SUCCESS");
    assert!((settled.6 - stage.leaf_cost - synthesis_spend).abs() < 1e-12);
    Ok(())
}

pub(in crate::app::work::native_plan) async fn check_preflight_fallback(
    pool: &PgPool,
    store: &InferenceStore,
    stage: &SynthesisStage,
) -> TestResult<()> {
    let mut tx = pool.begin().await?;
    for _ in 0..2 {
        assert_eq!(
            fallback_before_synthesis_in(store, &mut tx, stage)
                .await
                .expect("publish or replay without opening a synthesis inference"),
            ParentSettlement::Completed,
        );
    }
    tx.commit().await?;
    let (result, cost, has_call): (Value, f64, bool) = sqlx::query_as(
        "SELECT execution_result,cost,
                EXISTS (SELECT FROM public.llm_inferences WHERE id=$2)
             OR EXISTS (SELECT FROM public.work_attempts WHERE id=$3)
         FROM public.work WHERE id=$1 AND status='SUCCESS' AND lease_token IS NULL AND lease_owner IS NULL",
    )
    .bind(stage.publication.work_id)
    .bind(stage.inference_id)
    .bind(stage.attempt_id)
    .fetch_one(pool)
    .await?;
    assert_eq!(result["result"], stage.aggregate);
    assert!((cost - stage.base_cost - stage.leaf_cost).abs() < 1e-12);
    assert!(!has_call);
    Ok(())
}

async fn settle_non_success(
    pool: &PgPool,
    store: &InferenceStore,
    stage: &SynthesisStage,
    expected: InferenceState,
) -> TestResult<()> {
    let claim = store
        .claim(stage.inference_id)
        .await?
        .expect("claim synthesis inference");
    let request: InferenceRequest = serde_json::from_value(claim.request)?;
    let mut result = AIResult::new(&request);
    if expected == InferenceState::Interrupted {
        result.fail(InferenceError::Cancelled);
        assert_eq!(store.finish(&claim.lease, &result, true).await?, expected);
        return Ok(());
    }
    let mut tx = pool.begin().await?;
    let scope =
        execution::authorize_call(&mut tx, stage.inference_id, &request, &claim.authority).await?;
    let (provider_id, provider_name, model): (i32, String, String) = sqlx::query_as(
        "SELECT p.id,p.name,m.llm_name FROM public.llms m
         JOIN public.llm_providers p ON p.id=m.llm_provider_id WHERE m.id=$1",
    )
    .bind(request.llm_id)
    .fetch_one(&mut *tx)
    .await?;
    let call_id = store
        .start_call_in(
            &mut tx,
            &claim.lease,
            &CallAdmission {
                llm_id: request.llm_id,
                provider_id,
                priority: 2,
                provider_name: &provider_name,
                provider_code: None,
                model: &model,
                run_id: stage.run_id,
                work_id: Some(stage.publication.work_id),
                work_attempt_id: Some(stage.attempt_id),
                agent_id: Some(scope.agent_id),
                conversation_round_id: None,
                deep_session_id: None,
                deep_submission_id: None,
                purpose: &request.purpose,
                codex: None,
            },
        )
        .await?;
    tx.commit().await?;
    result.fail(InferenceError::Provider("Synthetic rejected synthesis."));
    let spent = 0.032;
    assert_eq!(
        store
            .settle_call(
                &claim.lease,
                call_id,
                &result,
                CallAccounting {
                    cost: spent,
                    inference_cost: spent,
                    ..CallAccounting::default()
                },
                false
            )
            .await?,
        expected
    );
    assert!((store.read(stage.inference_id).await?.cost - spent).abs() < 1e-12);
    Ok(())
}
