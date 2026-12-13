use super::*;
use crate::app::process::{lab_run_evidence, launch_lab_case};

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_process_lab_replay_and_visibility_follow_live_grants() {
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test",
    );
    let marker = Uuid::new_v4().simple().to_string();
    let owner = user(
        &pool,
        format!("process-lab-owner-{marker}"),
        Some("PROCESS_LAUNCH"),
    )
    .await;
    let other = user(&pool, format!("process-lab-other-{marker}"), None).await;
    let (agent, definition, _) = realtime::seed_definition(&pool, owner.id, &marker).await;
    let code = format!("realtime-process-{marker}");
    let actor = Actor {
        user: crate::core::user::profile(&pool, owner.id).await.unwrap(),
        role_id: None,
        web_session: false,
        session_family: None,
        auth_version: 0,
        api_token_label: None,
        api_token_hash: None,
    };
    let id = Uuid::new_v4();
    let mut case = json!({"id":id,"input":{},"files":[],"responses":{"node":{}}});
    let mut tx = pool.begin().await.unwrap();
    assert_eq!(
        launch_lab_case(&mut tx, &actor, agent, &code, &case)
            .await
            .unwrap_err()
            .status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    case["responses"] = json!({});
    let run = launch_lab_case(&mut tx, &actor, agent, &code, &case)
        .await
        .unwrap();
    assert_eq!(
        launch_lab_case(&mut tx, &actor, agent, &code, &case)
            .await
            .unwrap(),
        run
    );
    assert_eq!(
        sqlx::query_scalar::<_, String>(
            "SELECT idempotency_key FROM public.process_runs WHERE id=$1"
        )
        .bind(run)
        .fetch_one(&mut *tx)
        .await
        .unwrap(),
        format!("lab-process-case:{id}")
    );
    assert_eq!(
        lab_run_evidence(&mut tx, &actor, agent, run).await.unwrap()["status"],
        "queued"
    );
    assert_eq!(
        lab_run_evidence(&mut tx, &actor, agent + 1, run)
            .await
            .unwrap_err()
            .status(),
        StatusCode::FORBIDDEN
    );
    // Transfer the definition to an unrelated owner. The run is still queued
    // and its original launcher must not be enough to read or replay it.
    sqlx::query("UPDATE public.process_definitions SET agent_id=NULL,owner_user_id=$2 WHERE id=$1")
        .bind(definition)
        .bind(other.id)
        .execute(&mut *tx)
        .await
        .unwrap();
    assert_eq!(
        lab_run_evidence(&mut tx, &actor, agent, run)
            .await
            .unwrap_err()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert!(
        launch_lab_case(&mut tx, &actor, agent, &code, &case)
            .await
            .is_err()
    );
    tx.rollback().await.unwrap();
}
