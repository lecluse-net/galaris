use super::*;
use crate::app::{
    file_share::managed,
    llm::{
        analysis_read::{self, analyze},
        store::InferenceStore,
    },
    messenger::native_resources::image_fixture::publish_attachment,
};
use std::sync::atomic::{AtomicUsize, Ordering};

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL, Poppler and the synthetic image mount"]
async fn postgres_chat_published_pdf_reloads_authorized_physical_pages()
-> Result<(), Box<dyn std::error::Error>> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let pool = PgPoolOptions::new()
        .max_connections(8)
        .connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?)
        .await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await?,
        "rust_test"
    );
    use crate::{app::signals, core::websocket};
    let shutdown = CancellationToken::new();
    let ready = Arc::new(tokio::sync::Notify::new());
    let (_router, _io) = websocket::attach_with_wakeups(
        axum::Router::new(),
        crate::core::http::AppState {
            pool: pool.clone(), encryption: None, secure_cookies: false, shutdown: shutdown.clone(),
        },
        "https://example.invalid", &crate::app::realtime::POLICIES,
        vec![signals::wakeup(), websocket::Wakeup::Notice("test.ready", ready.clone())],
    );
    tokio::time::timeout(Duration::from_secs(5), ready.notified()).await?;
    let mut analysis = signals::ANALYSIS.clock(Duration::from_secs(5));
    let mut cancellation = signals::PDF_CANCEL.clock(Duration::from_secs(5));
    tokio::join!(analysis.tick(), cancellation.tick());
    let root = crate::core::storage::configured_file_root().expect("isolated disk store");
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |Json(input): Json<Value>| async move {
            let payload = input["messages"].to_string();
            let answer = match count.fetch_add(1, Ordering::SeqCst) {
                0 => {
                    assert!(
                        payload.contains("physical page 1]")
                            && !payload.contains("physical page 500]")
                    );
                    "First evidence"
                }
                1 => {
                    assert!(
                        payload.contains("physical page 500]")
                            && payload.contains("Synthetic page 500")
                    );
                    "Last evidence"
                }
                2 => {
                    assert!(
                        payload.contains("First evidence") && payload.contains("Last evidence")
                    );
                    "Verified answer"
                }
                3 if payload.contains("Answer with no evidence") => "  ",
                4 if payload.contains("Private report Q-19") => "Evidence Q-19",
                5 if payload.contains("Evidence Q-19") => "Verified Q-19",
                _ => panic!("repeat charge"),
            };
            worker::tests::stream_answer("chat-fixture-model", answer)
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let endpoint = format!("http://{}/v1", listener.local_addr()?);
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let room = Uuid::new_v4();
    let (owner, _) = new_user(&pool, &format!("pdf-{room}")).await;
    let (agent, connection, _, _) = create_room(&pool, room, owner, &endpoint).await;
    let role = named_role(&pool, owner, &format!("pdf-{room}"), true).await;
    sqlx::query("INSERT INTO role_privileges(role_id,privilege_id) SELECT $1,id FROM privileges WHERE code='DOCUMENT_ACCESS' ON CONFLICT DO NOTHING")
        .bind(role).execute(&pool).await?;
    sqlx::query("INSERT INTO services(code,label,description,connection_schema) VALUES('document','Document','','{}'),('file_sharing','File sharing','','{}') ON CONFLICT(code) DO NOTHING")
        .execute(&pool).await?;
    sqlx::query("INSERT INTO connections(agent_id,service_id,active) SELECT $1,id,true FROM services WHERE code IN ('document','file_sharing')")
        .bind(agent).execute(&pool).await?;
    sqlx::query("INSERT INTO connection_params(connection_id,param_name,param_value) SELECT c.id,'services.management_scope','personal'
        FROM connections c JOIN services s ON s.id=c.service_id WHERE c.agent_id=$1 AND s.code='document'")
        .bind(agent).execute(&pool).await?;
    let model:i32=sqlx::query_scalar("UPDATE llm_profiles SET document_llm_id=text_low_llm_id WHERE id=(SELECT profile_id FROM agents WHERE id=$1) RETURNING document_llm_id")
        .bind(agent).fetch_one(&pool).await?;
    sqlx::query("UPDATE llm_providers SET provider_type='openai_compatible',api_key='synthetic-key',is_active=true WHERE id=(SELECT llm_provider_id FROM llms WHERE id=$1)")
        .bind(model).execute(&pool).await?;
    let uri = publish_attachment(
        &pool,
        &root,
        room,
        owner,
        connection,
        Some(crate::app::image::pdf::physical_pages()),
    )
    .await;
    let args = json!({"uri":uri,"question":"Read all pages.","model_slot":"document","idempotency_key":room,"max_calls":3,"revision":null});
    let mut tx = pool.begin().await?;
    let authority = analyze::snapshot(&mut tx, agent, &args).await.unwrap();
    let run = analyze::enqueue(&mut tx, agent, &args, &authority, None)
        .await
        .unwrap();
    let id: Uuid = serde_json::from_value(run["run_id"].clone())?;
    tx.commit().await?;
    tokio::time::timeout(Duration::from_secs(2), analysis.tick()).await?;
    for batch in 0..3 {
        // No cache survives these steps, as after a restart.
        let store = InferenceStore::new(pool.clone());
        analyze::tick(&pool, &store).await.unwrap();
        let job = Uuid::new_v5(&id, format!("document-batch:{batch}").as_bytes());
        let checkpoint: Value =
            sqlx::query_scalar("SELECT checkpoint FROM llm_document_analyses WHERE id=$1")
                .bind(id)
                .fetch_one(&pool)
                .await?;
        assert_eq!(checkpoint["physical_pages"], 500);
        assert_eq!(checkpoint["pending_inference"], json!(job));
        assert!(!store.can_access(job, Some(owner), None).await.unwrap());
        for _ in 0..2 {
            worker::execute(job, &store, &pool, None, &CancellationToken::new())
                .await
                .unwrap();
        }
        tokio::time::timeout(Duration::from_secs(2), analysis.tick()).await?;
        analyze::tick(&pool, &store).await.unwrap();
    }
    let mut tx = pool.begin().await?;
    let permit = analysis_read::authorize(&mut tx, agent, None)
        .await
        .unwrap();
    let query = json!({"run_id":id});
    let output = permit
        .read(&mut tx, query.as_object().unwrap())
        .await
        .unwrap();
    assert_eq!(output["status"], "success", "{output}");
    assert_eq!(output["output"]["coverage"]["expected_units"], 500);
    assert_eq!(output["output"]["answer"], "Verified answer");
    assert_eq!(calls.load(Ordering::SeqCst), 3);
    let mut empty = args.clone();
    empty["idempotency_key"] = json!(Uuid::new_v4());
    empty["question"] = json!("Answer with no evidence");
    let fresh = analyze::snapshot(&mut tx, agent, &empty).await.unwrap();
    let queued = analyze::enqueue(&mut tx, agent, &empty, &fresh, None)
        .await
        .unwrap();
    let empty_id: Uuid = serde_json::from_value(queued["run_id"].clone())?;
    tx.commit().await?;
    let store = InferenceStore::new(pool.clone());
    analyze::tick(&pool, &store).await.unwrap();
    let job = Uuid::new_v5(&empty_id, b"document-batch:0");
    worker::execute(job, &store, &pool, None, &CancellationToken::new())
        .await
        .unwrap();
    for _ in 0..2 {
        analyze::tick(&pool, &store).await.unwrap();
    }
    let mut tx = pool.begin().await?;
    let permit = analysis_read::authorize(&mut tx, agent, None)
        .await
        .unwrap();
    let failed = permit
        .read(&mut tx, json!({"run_id":empty_id}).as_object().unwrap())
        .await
        .unwrap();
    assert_eq!(
        failed["error"]["code"], "document_inference_empty",
        "{failed}"
    );
    assert_eq!(failed["output"]["coverage"]["completed_batches"], 0);
    assert_eq!(calls.load(Ordering::SeqCst), 4);
    let file = Uuid::new_v4();
    let private = managed::create(
        &mut tx,
        &root,
        managed::Create {
            id: file,
            agent_id: agent,
            name: "private.txt",
            media_type: "text/plain",
            content: b"Private report Q-19".to_vec(),
        },
    )
    .await
    .unwrap();
    let mut owned = args.clone();
    owned["uri"] = json!(private);
    owned["idempotency_key"] = json!(file);
    let snapshot = analyze::snapshot(&mut tx, agent, &owned).await.unwrap();
    let queued = analyze::enqueue(&mut tx, agent, &owned, &snapshot, None)
        .await
        .unwrap();
    let private_id: Uuid = serde_json::from_value(queued["run_id"].clone())?;
    tx.commit().await?;
    for batch in 0..2 {
        analyze::tick(&pool, &store).await.unwrap();
        let job = Uuid::new_v5(&private_id, format!("document-batch:{batch}").as_bytes());
        worker::execute(job, &store, &pool, None, &CancellationToken::new())
            .await
            .unwrap();
        analyze::tick(&pool, &store).await.unwrap();
    }
    let mut tx = pool.begin().await?;
    let permit = analysis_read::authorize(&mut tx, agent, None)
        .await
        .unwrap();
    let private_query = json!({"run_id":private_id});
    assert_eq!(
        permit
            .read(&mut tx, private_query.as_object().unwrap())
            .await
            .unwrap()["output"]["answer"],
        "Verified Q-19"
    );
    assert_eq!(calls.load(Ordering::SeqCst), 6);
    let search = crate::app::document::mcp_reads::authorize(
        &mut tx,
        agent,
        None,
        None,
        crate::app::services::native_capabilities::DocumentRead::Search,
    )
    .await
    .unwrap();
    let find = json!({"uri":private,"mode":"text","query":"private report"});
    let hits: Value = serde_json::from_str(
        &search
            .read(&mut tx, find.as_object().unwrap())
            .await
            .unwrap(),
    )?;
    assert_eq!(
        hits["hits"][0]["passages"][0],
        json!({"page":1,"start":0,"end":19,"text":"Private report Q-19"})
    );
    let original: String =
        sqlx::query_scalar("SELECT xmin::text FROM file_derivatives WHERE file_id=$1")
            .bind(file)
            .fetch_one(&mut *tx)
            .await?;
    tx.commit().await?;
    let mut tx = pool.begin().await?;
    let permit = analysis_read::authorize(&mut tx, agent, None)
        .await
        .unwrap();
    let search = crate::app::document::mcp_reads::authorize(
        &mut tx,
        agent,
        None,
        None,
        crate::app::services::native_capabilities::DocumentRead::Search,
    )
    .await
    .unwrap();
    let missing = json!({"uri":private,"mode":"text","query":"absent"});
    let none: Value = serde_json::from_str(
        &search
            .read(&mut tx, missing.as_object().unwrap())
            .await
            .unwrap(),
    )?;
    assert_eq!(none["hits"], json!([]));
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT xmin::text FROM file_derivatives WHERE file_id=$1")
            .bind(file)
            .fetch_one(&mut *tx)
            .await?,
        original
    );
    sqlx::query("UPDATE file_derivatives SET payload='{}' WHERE file_id=$1")
        .bind(file)
        .execute(&mut *tx)
        .await?;
    let rebuilt: Value = serde_json::from_str(
        &search
            .read(&mut tx, find.as_object().unwrap())
            .await
            .unwrap(),
    )?;
    assert_eq!(hits, rebuilt);
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT payload<>'{}'::jsonb FROM file_derivatives WHERE file_id=$1"
        )
        .bind(file)
        .fetch_one(&mut *tx)
        .await?
    );
    sqlx::query("DELETE FROM file_owners WHERE file_id=$1")
        .bind(file)
        .execute(&mut *tx)
        .await?;
    assert!(
        permit
            .read(&mut tx, private_query.as_object().unwrap())
            .await
            .is_err()
    );
    assert!(analyze::snapshot(&mut tx, agent, &owned).await.is_err());
    assert!(
        search
            .read(&mut tx, find.as_object().unwrap())
            .await
            .is_err()
    );
    crate::core::storage::retire_file_reference(
        &mut tx,
        &root,
        &format!("agent-file://{agent}/{file}"),
        Some(owner),
    )
    .await
    .unwrap();
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT NOT EXISTS(SELECT FROM file_derivatives WHERE file_id=$1)"
        )
        .bind(file)
        .fetch_one(&mut *tx)
        .await?
    );
    // Hold the real Poppler slots. The worker must release its row before
    // waiting, observe cancellation and finish without billing a first batch.
    let mut stop = args.clone();
    stop["idempotency_key"] = json!(Uuid::new_v4());
    let before = analyze::snapshot(&mut tx, agent, &stop).await.unwrap();
    let queued = analyze::enqueue(&mut tx, agent, &stop, &before, None)
        .await
        .unwrap();
    let stopped: Uuid = serde_json::from_value(queued["run_id"].clone())?;
    tx.commit().await?;
    assert!(tokio::time::timeout(Duration::from_millis(150), cancellation.tick()).await.is_err());
    let slots = crate::app::image::pdf::occupy_renderers().await;
    let background = pool.clone();
    let preparation = tokio::spawn(async move { analyze::tick(&background, &store).await });
    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            if sqlx::query_scalar::<_, bool>(
                "SELECT lease_token IS NOT NULL FROM llm_document_analyses WHERE id=$1",
            )
            .bind(stopped)
            .fetch_one(&pool)
            .await
            .unwrap()
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let mut tx = pool.begin().await.unwrap();
        let guard = analysis_read::cancel_snapshot(
            &mut tx,
            agent,
            owner,
            "personal",
            &json!({"run_id":stopped}),
        )
        .await
        .unwrap();
        assert_eq!(
            analysis_read::cancel(&mut tx, &guard).await.unwrap()["status"],
            "cancelling"
        );
        tx.commit().await.unwrap();
        tokio::time::timeout(Duration::from_secs(2), cancellation.tick()).await.unwrap();
        preparation.await.unwrap().unwrap();
    })
    .await
    .expect("conversion did not yield to cancellation");
    drop(slots);
    assert_eq!(analysis_read::drain_cancellations(&pool).await.unwrap(), 1);
    assert_eq!(analysis_read::drain_cancellations(&pool).await.unwrap(), 0);
    let mut tx = pool.begin().await?;
    let permit = analysis_read::authorize(&mut tx, agent, None)
        .await
        .unwrap();
    assert_eq!(
        permit
            .read(&mut tx, json!({"run_id":stopped}).as_object().unwrap())
            .await
            .unwrap()["status"],
        "cancelled"
    );
    assert_eq!(calls.load(Ordering::SeqCst), 6);
    sqlx::query("DELETE FROM role_privileges WHERE role_id=$1 AND privilege_id=(SELECT id FROM privileges WHERE code='FILE_ACCESS')")
        .bind(role).execute(&mut *tx).await?;
    assert!(
        permit
            .read(&mut tx, query.as_object().unwrap())
            .await
            .is_err()
    );
    tx.commit().await?;
    crate::app::mcp::exercise_file_search(&pool, agent, role).await?;
    shutdown.cancel();
    server.abort();
    Ok(())
}
