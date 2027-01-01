use super::super::tests::source;
use crate::app::{
    lab::routes::tests::{reader, serve},
    inference::transport::provider_transport,
};
use axum::http::StatusCode;
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_lab_work_analysis_captures_visible_evidence_and_redacts_secrets()
-> Result<(), Box<dyn std::error::Error>> {
    crate::subscribe_process_events();
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await?,
        "rust_test"
    );
    let (editor, assignment) = reader(&pool, "EVALUATION_EDIT").await;
    let (other, second) = reader(&pool, "EVALUATION_EDIT").await;
    let root = source(&pool, assignment).await;
    let hidden = source(&pool, second).await;
    let dataset = Uuid::new_v4();
    sqlx::query("INSERT INTO lab_evaluation_datasets(id,mechanism,name) VALUES($1,'work_analysis','Synthetic diagnosis')")
        .bind(dataset).execute(&pool).await?;
    sqlx::query("UPDATE work SET source_work_id=$2, label='Hidden related item' WHERE id=$1")
        .bind(hidden)
        .bind(root)
        .execute(&pool)
        .await?;
    sqlx::query("UPDATE work SET data=$2, last_error='Bearer synthetic-long-key' WHERE id=$1")
        .bind(root)
        .bind(json!({"nested":[{"api-key":"synthetic-private"}]}))
        .execute(&pool)
        .await?;
    let child = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO work(id,parent_id,agent_id,label,status,ai,cost)
        SELECT $2,id,agent_id,'Related work','ERROR',true,0 FROM work WHERE id=$1",
    )
    .bind(root)
    .bind(child)
    .execute(&pool)
    .await?;
    let attempt = Uuid::new_v4();
    sqlx::query("INSERT INTO work_attempts(id,work_id,attempt_number,phase,status,worker_id,lease_token,data)
        VALUES($1,$2,1,'EXEC','ERROR','synthetic',gen_random_uuid(),$3)")
        .bind(attempt).bind(child).bind(json!({"webhook_token":"synthetic-private"}))
        .execute(&pool).await?;
    sqlx::query("INSERT INTO llm_calls(id,work_id,started_at,created_at,updated_at,status,provider_name,
            effective_model,requested_model,stream,request_messages,prompt,system_prompt,response_text,
            reasoning,tool_calls,usage,input_tokens,output_tokens,total_tokens,cache_read_tokens,
            cache_write_tokens,reasoning_tokens,duration)
        VALUES(gen_random_uuid(),$1,now(),now(),now(),'error','Synthetic','effective','requested',false,
            '[]','Plan the report','System','','',$2,'{}',0,0,0,0,0,0,0)")
        .bind(root).bind(json!([{"name":"example","arguments":{"client_secret":"synthetic-private"}}]))
        .execute(&pool).await?;
    // Both runs name the same Work. Only one launcher belongs to the editor.
    sqlx::query(
        "WITH config AS (
            INSERT INTO share_configs(id,resource_kind)
            VALUES(gen_random_uuid(),'process') RETURNING id
         ), service AS (
            INSERT INTO services(code,label,description,connection_schema)
            VALUES($3,'Synthetic','','{}') RETURNING id
         ), definition AS (
            INSERT INTO process_definitions(service_id,engine_process_id,label,share_id,share_kind)
            SELECT service.id,$3,'Synthetic',config.id,'process' FROM service,config RETURNING id
         )
         INSERT INTO process_runs(id,process_id,launcher_agent_id,work_id,engine_code,
            correlation_id,callback_token,status)
         SELECT gen_random_uuid(),d.id,w.agent_id,$1,'n8n',w.id::text,'synthetic-private','running'
         FROM definition d CROSS JOIN work w WHERE w.id IN ($1,$2)",
    )
    .bind(root)
    .bind(hidden)
    .bind(format!("analysis-{root}"))
    .execute(&pool)
    .await?;
    let (base, shutdown, server) = serve(&pool).await;
    let url = format!("{base}/work_analysis/datasets/{dataset}/cases/from-work");
    let transport = provider_transport().unwrap();
    let client = transport.inner().unwrap();
    let post = |user: &str, body: &Value| {
        client
            .post(&url)
            .bearer_auth(user)
            .header("Content-Type", "application/json")
            .body(body.to_string())
            .send()
    };
    let mut body = json!({"work_id":root});
    assert_eq!(post(&other, &body).await?.status(), StatusCode::NOT_FOUND);
    let response = post(&editor, &body).await?;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let conflict: Value = response.json().await?;
    assert_eq!(conflict["detail"]["code"], "dataset_parameters_mismatch");
    body["confirmation_token"] = conflict["detail"]["confirmation_token"].clone();
    let response = post(&editor, &body).await?;
    assert_eq!(response.status(), StatusCode::CREATED);
    let result: Value = response.json().await?;
    assert_eq!(result["readiness"], "draft");
    assert_eq!(result["source_work_id"], json!(root));
    let input = &result["input_data"]["variable_value"];
    assert_eq!(
        input["selected_work"]["data"]["nested"][0]["api-key"],
        "[REDACTED]"
    );
    assert_eq!(input["related_work_items"].as_array().unwrap().len(), 1);
    assert_eq!(
        input["related_work_items"][0]["uri"],
        format!("galaris://work/{child}")
    );
    assert_eq!(input["attempts"][0]["id"], json!(attempt));
    assert_eq!(input["llm_calls"][0]["status"], "error");
    assert_eq!(input["process_runs"].as_array().unwrap().len(), 1);
    assert_eq!(input["process_runs"][0]["correlation_id"], json!(root));
    assert!(input["process_runs"][0].get("callback_token").is_none());
    let signals = input["deterministic_signals"].as_array().unwrap();
    for code in [
        "llm_call_failures",
        "attempt_failures",
        "related_work_failures",
    ] {
        assert!(signals.iter().any(|signal| signal["code"] == code));
    }
    assert!(input.get("available_tools").is_none());
    let capture = &result["source_capture"]["input_data"];
    assert!(capture["available_tools"].is_array());
    let configuration = &capture["agent_configuration"];
    assert_eq!(configuration["driver"], "internal");
    let mut tx = pool.begin().await?;
    let capabilities = crate::app::harnesses::configuration::native_capabilities(&mut tx, "internal")
        .await
        .expect("native driver policy");
    tx.commit().await?;
    for capability in ["console_execution", "file_tools", "voice_calling"] {
        assert_eq!(
            configuration["tool_profile"][capability],
            capabilities.contains(capability),
            "captured capability {capability}"
        );
    }
    for text in [
        "synthetic-private",
        "synthetic-long-key",
        "Hidden related item",
    ] {
        assert!(!result.to_string().contains(text));
    }
    shutdown.cancel();
    server.await?;
    Ok(())
}
