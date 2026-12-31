use super::*;
use crate::core::{database, settings::Settings};
use axum::{Json, Router, routing::post};

#[test]
fn memory_work_capture_redacts_secrets_and_keeps_well_formed_references_for_validation() {
    let mut payload =
        json!({"language":"fr","objective":" Inspect ","answer":"Bearer synthetic_value"});
    let (text, language) = transcript(&payload).unwrap();
    assert_eq!(language, "fr");
    assert_eq!(
        text,
        "Demande utilisateur:\nInspect\n\nRésultat:\nBearer [redacted]"
    );
    payload["objective"] = json!("-----BEGIN PRIVATE KEY-----");
    assert!(transcript(&payload).is_err());
    let contact = Uuid::new_v4();
    let output = json!({"facts":[{"predicate":"likes_music","subject_ref":format!("memory://{contact}"),"value":true}]});
    assert_eq!(facts(&output, 7).unwrap().len(), 1);
    let valid = &output["facts"][0];
    let mixed = json!({"facts":[{"predicate":"bad","value":null},valid]});
    assert_eq!(facts(&mixed, 7).unwrap(), vec![valid.clone()]);
    assert!(facts(&json!({"facts":[{"value":null}]}), 7).is_err());
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL after DbAdmin"]
async fn postgres_memory_work_capture_uses_one_private_inference_and_checks_its_lease()
-> Result<(), Box<dyn std::error::Error>> {
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    crate::core::tls::install_default();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}/v1", listener.local_addr()?);
    let missing = Uuid::new_v4();
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |Json(request): Json<Value>| async move {
            let text = request["messages"].to_string();
            assert!(text.contains("password=[redacted]") && text.contains("Demande utilisateur"));
            assert!(!text.contains("fixture-password"));
            assert!(request.get("max_tokens").is_none());
            assert!(request.get("max_completion_tokens").is_none());
            inference::tests::stream_answer(
                "synthetic-extraction",
                &json!({"facts":[
                    {"predicate":"review_target","value":"draft"},
                    {"subject_ref":format!("memory://{missing}"),"predicate":"likes_music","value":true}
                ]}).to_string(),
            )
        }),
    );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let work = Uuid::new_v4();
    let job = Uuid::new_v4();
    let mut tx = pool.begin().await?;
    let (agent,owner)=sqlx::query_as::<_,(i32,i32)>(
        "WITH title AS (INSERT INTO titles(label,gender) VALUES('Synthetic','F') RETURNING id),
        usr AS (INSERT INTO users(email,hashed_password,is_active) VALUES($1,'synthetic',true) RETURNING id),
        provider AS (INSERT INTO llm_providers(name,provider_type,base_url,api_key,max_concurrent_calls,is_active)
            VALUES($2,'openai_compatible',$3,'synthetic-key',1,true) RETURNING id),
        model AS (INSERT INTO llms(llm_provider_id,code,llm_name,label,cost_per_input_token,cost_per_output_token)
            SELECT id,$2,'synthetic-extraction','Synthetic',1000,2000 FROM provider RETURNING id),
        profile AS (INSERT INTO llm_profiles(code,label,created_at,updated_at,text_standard_llm_id)
            SELECT $2,'Synthetic',now(),now(),id FROM model RETURNING id)
        INSERT INTO agents(code,user_id,title_id,first_name,last_name,profile_id)
        SELECT $2,usr.id,title.id,'Ana','Field',profile.id FROM title,usr,profile RETURNING id,user_id")
        .bind(format!("capture-{work}@example.invalid")).bind(format!("capture-{}",work.simple())).bind(url)
        .fetch_one(&mut *tx).await?;
    sqlx::query("INSERT INTO work(id,label,agent_id,requester_user_id,ai,cost,objective,status,data,execution_result)
         VALUES($1,'Draft',$2,$3,false,0,repeat('Synthetic review objective ',10),'SUCCESS',$4,$5)")
        .bind(work).bind(agent).bind(owner).bind(json!({"language":"fr"}))
        .bind(json!({"success":true,"result":"Confirmed password=fixture-password","tools_used":[]}))
        .execute(&mut *tx).await?;
    let payload = enqueue::eligible(&mut tx, work).await?.unwrap();
    sqlx::query(
        "INSERT INTO memory_automation_jobs(id,kind,idempotency_key,payload)
        VALUES($1,'work_capture',$2,$3)",
    )
    .bind(job)
    .bind(format!("work_capture:{work}"))
    .bind(payload)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    let shutdown = CancellationToken::new();
    Box::pin(worker::tick(&pool, None, &shutdown, Some(job))).await?;
    server.abort();
    let (id, request, authority, status, record, job_status): (
        Uuid,
        Value,
        Value,
        String,
        Value,
        String,
    ) = sqlx::query_as(
        "SELECT i.id,i.request,i.authority,i.status,j.payload,j.status
         FROM llm_inferences i CROSS JOIN memory_automation_jobs j
         WHERE i.authority->>'source_kind'=$1 AND i.authority->>'source_id'=$2 AND j.id=$3",
    )
    .bind(SOURCE)
    .bind(work.to_string())
    .bind(job)
    .fetch_one(&pool)
    .await?;
    assert_eq!(status, "completed");
    assert_eq!(job_status, "success");
    assert_eq!(record["atomic_facts"][0]["value"], "draft");
    // Both facts reached the checkpoint. Live resolution must keep only
    // the accessible one and must not publish the unavailable contact.
    assert_eq!(
        record["atomic_facts"][1]["subject_ref"],
        format!("memory://{missing}")
    );
    let outcomes: (i64, i64, i64) = sqlx::query_as(
        "SELECT count(*),
                count(*) FILTER (WHERE c.status='accepted' AND m.owner_agent_id=$1
                    AND m.metadata#>>'{atomic_fact,value}'='draft'),
                count(*) FILTER (WHERE c.status='rejected' AND c.target_item_id IS NULL
                    AND c.metadata->>'rejection_reason'='unavailable_reference'
                    AND strpos(c.content || c.metadata::text, $3)=0)
         FROM memory_candidates c LEFT JOIN memory_items m ON m.id=c.target_item_id
         WHERE c.agent_id=$1 AND c.source_kind='work' AND c.source_ref=$2",
    )
    .bind(agent)
    .bind(format!("work:{work}"))
    .bind(missing.to_string())
    .fetch_one(&pool)
    .await?;
    assert_eq!(outcomes, (2, 1, 1));
    assert!(request["run_file"].is_string());
    assert!(request.get("prompt").is_none());
    let frozen = crate::app::inference::store::hydrate_input(id, request).await?;
    assert!(frozen["prompt"].as_str().unwrap().contains("password=[redacted]"));
    assert!(!frozen.to_string().contains("fixture-password"));
    let store = InferenceStore::new(pool.clone());
    assert!(!store.can_access(id, Some(owner), None).await.unwrap());
    let count:i64=sqlx::query_scalar("SELECT count(*) FROM llm_calls
        WHERE work_id=$1 AND agent_id=$2 AND purpose='memory.conversation_summary' AND status='completed'")
        .bind(work).bind(agent).fetch_one(&pool).await?;
    assert_eq!(count, 1);
    let origin: Origin = serde_json::from_value(authority["origin_claim"].clone())?;
    let mut tx = pool.begin().await?;
    assert!(matches!(
        origin.input(&mut tx, None).await,
        Err(InferenceError::Forbidden)
    ));
    tx.rollback().await?;
    Ok(())
}
