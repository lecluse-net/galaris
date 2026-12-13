use super::*;
use crate::{
    app::lab::{operations, routes::tests::reader, worker::tests::chunks},
    core::params::crypto::Encryption,
};
use axum::{Router, routing::post};
use sqlx::PgPool;
use std::sync::{Arc, Mutex};
use tokio_util::sync::CancellationToken;

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_lab_deferred_expected_checks_revision_and_publishes_once()
-> Result<(), Box<dyn std::error::Error>> {
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await?,
        "rust_test"
    );
    let _ = rustls::crypto::ring::default_provider().install_default();
    let state = AppState {
        pool: pool.clone(),
        secure_cookies: false,
        shutdown: CancellationToken::new(),
        encryption: Some(Arc::new(
            Encryption::from_master_key(Some("synthetic Lab generation test key"), false).unwrap(),
        )),
    };
    let (_, assignment) = reader(&pool, "OUTCOME_REFLECTION_EVALUATION_EDIT").await;
    let key = Uuid::new_v4();
    let (agent,user):(i32,i32)=sqlx::query_as(
        "WITH title AS (INSERT INTO titles(label,gender) VALUES('Synthetic','X') RETURNING id)
         INSERT INTO agents(user_id,title_id,code,first_name,last_name,agent_driver)
         SELECT a.user_id,t.id,$2,'Synthetic','Analyst','internal' FROM title t CROSS JOIN assignments a
         WHERE a.id=$1 RETURNING id,user_id"
    ).bind(assignment).bind(format!("operation-{}",key.simple())).fetch_one(&pool).await?;
    sqlx::query(
        "INSERT INTO services(code,label,description,connection_schema)
        VALUES('lab','Lab','','{}') ON CONFLICT(code) DO NOTHING",
    )
    .execute(&pool)
    .await?;
    sqlx::query("WITH link AS (
        INSERT INTO connections(agent_id,service_id,active,singleton_key)
        SELECT $1,id,true,0 FROM services WHERE code='lab'
        ON CONFLICT(agent_id,service_id,singleton_key) DO UPDATE SET active=true RETURNING id)
        INSERT INTO connection_function_state(connection_id,function_name,enabled,state)
        SELECT id,'lab_expected_generate',true,'enabled' FROM link
        ON CONFLICT(connection_id,capability_kind,function_name) DO UPDATE SET enabled=true,state='enabled'")
        .bind(agent).execute(&pool).await?;
    let (case,dataset,revision):(Uuid,Uuid,i32)=sqlx::query_as(
        "WITH d AS (INSERT INTO lab_evaluation_datasets(id,mechanism,name,parameters)
         VALUES(gen_random_uuid(),'outcome_reflection',$1,'{}') RETURNING id)
         INSERT INTO lab_evaluation_cases(id,dataset_id,name,input_data,expected_output,source_capture,enabled)
         SELECT gen_random_uuid(),id,'Synthetic case',$2,$3,$4,false FROM d RETURNING id,dataset_id,revision"
    ).bind(format!("Deferred {key}")).bind(json!({"variable_value":{"terminal_status":"SUCCESS","final_result":"Saved example"}}))
     .bind(json!({"private":"synthetic-oracle"})).bind(json!({"private":"synthetic-source"})).fetch_one(&pool).await?;
    let dataset_revision: i32 =
        sqlx::query_scalar("SELECT revision FROM lab_evaluation_datasets WHERE id=$1")
            .bind(dataset)
            .fetch_one(&pool)
            .await?;
    let calls = Arc::new(Mutex::new(Vec::new()));
    let recorded = calls.clone();
    let mock_db = pool.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let endpoint = format!("http://{}/v1", listener.local_addr()?);
    let provider = Router::new().route(
        "/v1/chat/completions",
        post(move |Json(body): Json<Value>| {
            let recorded = recorded.clone();
            let db = mock_db.clone();
            async move {
                let messages = body["messages"].to_string();
                recorded.lock().unwrap().push(messages.clone());
                if messages.contains("concurrent edit") {
                    sqlx::query("UPDATE lab_evaluation_cases SET revision=revision+1 WHERE id=$1")
                        .bind(case)
                        .execute(&db)
                        .await
                        .unwrap();
                }
                chunks(&body, json!({"lessons":[]}))
            }
        }),
    );
    let server = tokio::spawn(async move { axum::serve(listener, provider).await.unwrap() });
    let model:i32=sqlx::query_scalar(
        "WITH p AS (INSERT INTO llm_providers(name,base_url,is_active)
         VALUES($1,$2,true) RETURNING id)
         INSERT INTO llms(llm_provider_id,code,llm_name,label,cost_per_input_token,cost_per_output_token,pricing_updated_at)
         SELECT id,$1,'synthetic-expectation',$1,1000,2000,now() FROM p RETURNING id"
    ).bind(format!("deferred-{key}")).bind(&endpoint).fetch_one(&pool).await?;
    let snapshot = binding_model(&mut *pool.acquire().await?, model, "judge")
        .await
        .unwrap()
        .unwrap()
        .0;
    let seed = async |label: &str| {
        let operation = Uuid::new_v4();
        let frozen = json!({"action":"lab_expected_generate","mechanism":"outcome_reflection",
            "runtime":"internal","llm_id":model,"binding":snapshot["binding"],"reasoning_effort":null,
            "request":{"case_id":case,"revision":revision,"request":{"input_data":{
                "variable_value":{"terminal_status":"SUCCESS","final_result":label}}}},
            "revisions":{"case_id":case,"case_revision":revision,"dataset_id":dataset,"dataset_revision":dataset_revision}});
        sqlx::query_scalar::<_,Uuid>("INSERT INTO lab_operations(id,agent_id,idempotency_key,input,dispatch,authority,status,created_at,updated_at)
            VALUES($1,$2,$3,$4,$5,$6,'queued',now(),now()) RETURNING id")
            .bind(operation).bind(agent).bind(operation.to_string()).bind(&frozen)
            .bind(json!({"input":frozen})).bind(json!({"requester_user_id":user})).fetch_one(&pool).await
    };
    let first = seed("reviewable example").await?;
    assert!(Box::pin(operations::tick(&state, Some(first))).await?);
    let (status, payload, error): (String, Option<Value>, Option<Value>) = sqlx::query_as(
        "SELECT o.status,r.payload,o.error FROM lab_operations o LEFT JOIN lab_operation_results r
         ON r.operation_id=o.id AND r.id::text=o.output->>'result_id' WHERE o.id=$1",
    )
    .bind(first)
    .fetch_one(&pool)
    .await?;
    assert_eq!(status, "success", "{error:?}");
    let payload = payload.unwrap();
    assert_eq!(payload["output"], json!({"lessons":[]}));
    assert_eq!(payload["llm"]["id"], model);
    assert!(!Box::pin(operations::tick(&state, Some(first))).await?);
    let race = seed("concurrent edit").await?;
    assert!(Box::pin(operations::tick(&state, Some(race))).await?);
    let stale = seed("already stale").await?;
    assert!(Box::pin(operations::tick(&state, Some(stale))).await?);
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM lab_operation_results
        WHERE operation_id IN ($1,$2)"
        )
        .bind(race)
        .bind(stale)
        .fetch_one(&pool)
        .await?,
        0
    );
    assert_eq!(
        sqlx::query_scalar::<_, Value>(
            "SELECT expected_output FROM lab_evaluation_cases WHERE id=$1"
        )
        .bind(case)
        .fetch_one(&pool)
        .await?,
        json!({"private":"synthetic-oracle"})
    );
    server.abort();
    let messages = calls.lock().unwrap();
    assert_eq!(messages.len(), 2);
    assert!(messages[0].contains("reviewable example"));
    assert!(
        messages
            .iter()
            .all(|body| !body.contains("synthetic-oracle") && !body.contains("synthetic-source"))
    );
    Ok(())
}
