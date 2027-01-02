use super::*;
use crate::app::process::{lab_run_evidence, launch_lab_case};

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_process_lab_replay_and_visibility_follow_live_grants() {
    crate::subscribe_process_events();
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

    use crate::{app::process::journey_ports::managed, core::storage};
    let root = storage::configured_file_root().unwrap();
    sqlx::query(
        "INSERT INTO public.file_stores(id,code) VALUES(gen_random_uuid(),'disk')
        ON CONFLICT(code) DO NOTHING",
    )
    .execute(&pool)
    .await
    .unwrap();
    let disk_id: Uuid = sqlx::query_scalar("SELECT id FROM public.file_stores WHERE code='disk'")
        .fetch_one(&pool)
        .await
        .unwrap();
    let marker = root.join(".store-uuid");
    if !marker.exists() {
        std::fs::write(&marker, disk_id.to_string()).unwrap();
    }
    let file = Uuid::new_v4();
    let mut tx = pool.begin().await.unwrap();
    let content = vec![b'x'; 2_097_153];
    let uri = managed::create(
        &mut tx,
        &root,
        managed::Create {
            id: file,
            agent_id: agent,
            name: "source.txt",
            media_type: "text/plain",
            content: content.clone(),
        },
    )
    .await
    .ok()
    .unwrap();
    case["files"] =
        json!([{"slot":"first","description":"Draft","uri":uri},{"slot":"second","uri":uri}]);
    let run = launch_lab_case(&mut tx, &actor, agent, &code, &case)
        .await
        .unwrap();
    assert_eq!(
        launch_lab_case(&mut tx, &actor, agent, &code, &case)
            .await
            .unwrap(),
        run
    );
    tx.commit().await.unwrap();
    for _ in 0..10 {
        if !crate::app::process::advance_lab_run(&pool, run)
            .await
            .unwrap()
        {
            break;
        }
    }
    let row: (String, Option<String>) =
        sqlx::query_as("SELECT status,error_code FROM public.process_runs WHERE id=$1")
            .bind(run)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(row.0, "success", "{row:?}");
    let files: Vec<(Uuid, String, String, String)> = sqlx::query_as(
        "SELECT file_id,uri,origin_uri,description FROM public.process_run_files
         WHERE run_id=$1 AND deleted_at IS NULL ORDER BY position",
    )
    .bind(run)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(files.len(), 2);
    assert_ne!(files[0].0, files[1].0);
    assert_eq!(files[0].3, "Draft");
    for (copy, alias, source, _) in files {
        assert_ne!(copy, file);
        assert_eq!(source, uri);
        assert_eq!(
            alias,
            format!("galaris://processes/runs/{run}/attachments/{copy}")
        );
        assert_eq!(
            std::fs::read(root.join(storage::file_key(copy))).unwrap(),
            content
        );
    }

    // Revocation between selection and import must not turn a URI into a grant.
    case["id"] = json!(Uuid::new_v4());
    let mut tx = pool.begin().await.unwrap();
    let denied = launch_lab_case(&mut tx, &actor, agent, &code, &case)
        .await
        .unwrap();
    sqlx::query("DELETE FROM public.file_owners WHERE file_id=$1")
        .bind(file)
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert!(
        crate::app::process::advance_lab_run(&pool, denied)
            .await
            .unwrap()
    );
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT status='error' AND error_code='process_attachment_unavailable'
         AND NOT EXISTS (SELECT FROM public.process_run_files f WHERE f.run_id=$1)
         FROM public.process_runs WHERE id=$1"
        )
        .bind(denied)
        .fetch_one(&pool)
        .await
        .unwrap()
    );
}
