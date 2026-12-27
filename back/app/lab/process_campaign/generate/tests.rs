use super::*;
use crate::app::lab::{
    routes::tests::{reader, serve_inference},
    worker::tests::chunks,
};
use axum::{Router, routing::post};
use sqlx::PgPool;
use std::sync::{Arc, Mutex};

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_lab_process_generate_checks_scope_graph_count_and_publication()
-> Result<(), Box<dyn std::error::Error>> {
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await?,
        "rust_test"
    );
    let (editor, assignment) = reader(&pool, "PROCESS_EVALUATION_EDIT").await;
    let (viewer, _) = reader(&pool, "PROCESS_READ").await;
    let key = format!("lab-gen-{}", Uuid::new_v4().simple());
    let upstream = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let endpoint = format!("http://{}/v1", upstream.local_addr()?);
    let agent:i32 = sqlx::query_scalar(
        "WITH p AS (INSERT INTO llm_providers(name,base_url,is_active) VALUES($1,$2,true) RETURNING id),
         m AS (INSERT INTO llms(llm_provider_id,code,llm_name,label,cost_per_input_token,cost_per_output_token,pricing_updated_at)
         SELECT id,$1,'synthetic-process',$1,1000,2000,now() FROM p RETURNING id),
         profile AS (INSERT INTO public.llm_profiles(code,label,created_at,updated_at,text_high_llm_id)
         SELECT $1,'Process generation',now(),now(),id FROM m RETURNING id),
         t AS (INSERT INTO titles(label,gender) VALUES ('Process generation','X') RETURNING id)
         INSERT INTO agents(user_id,title_id,code,first_name,last_name,profile_id)
         SELECT a.user_id,t.id,$1,'Synthetic','Generation',profile.id
         FROM assignments a CROSS JOIN t CROSS JOIN profile WHERE a.id=$3 RETURNING id"
    ).bind(&key).bind(&endpoint).bind(assignment).fetch_one(&pool).await?;
    let xml = r#"<definitions xmlns="http://www.omg.org/spec/BPMN/20100524/MODEL" targetNamespace="urn:lab">
        <process id="linked" isExecutable="true">
            <startEvent id="start"/><endEvent id="end"/>
            <sequenceFlow id="flow" sourceRef="start" targetRef="end"/>
        </process>
    </definitions>"#;
    let id:i32=sqlx::query_scalar(
        "WITH cfg AS (
             INSERT INTO share_configs(id,resource_kind) VALUES(gen_random_uuid(),'process') RETURNING id
         ), service AS (
             INSERT INTO services(code,label,description,connection_schema)
             VALUES($1,'Synthetic Lab','','{}') RETURNING id
         )
         INSERT INTO process_definitions(owner_user_id,service_id,engine_process_id,label,
                                         code,bpmn_xml,share_id,share_kind)
         SELECT a.user_id,s.id,$1,'Test generation',$1,$2,cfg.id,'process'
         FROM cfg CROSS JOIN service s CROSS JOIN assignments a WHERE a.id=$3 RETURNING id"
    ).bind(&key).bind(xml).bind(assignment).fetch_one(&pool).await?;
    let requests = Arc::new(Mutex::new(Vec::new()));
    let seen = requests.clone();
    let db = pool.clone();
    let mock = Router::new().route(
        "/v1/chat/completions",
        post(move |Json(body): Json<Value>| {
            let seen = seen.clone();
            let db = db.clone();
            async move {
                let messages = body["messages"].to_string();
                seen.lock().unwrap().push(messages.clone());
                if messages.contains("change-revision") {
                    sqlx::query("UPDATE process_definitions SET revision=revision+1 WHERE id=$1")
                        .bind(id)
                        .execute(&db)
                        .await
                        .unwrap();
                }
                if messages.contains("many-fruits") {
                    let cases: Vec<_> = (1..=21)
                        .map(|i| json!({"input":{"fruit":format!("apple-{i}")}}))
                        .collect();
                    return chunks(&body, json!({"cases":cases}));
                }
                chunks(&body, json!({"cases":[{"input":{"fruit":"apple"}}]}))
            }
        }),
    );
    let provider = tokio::spawn(async move { axum::serve(upstream, mock).await.unwrap() });
    let (base, shutdown, server) = serve_inference(&pool).await;
    crate::core::tls::install_default();
    let client = reqwest::Client::builder().no_proxy().build()?;
    let call = async |token: &str, agent_id: i32, count: usize, label: &str| {
        client
            .post(format!("{base}/process-campaigns/datasets/generate"))
            .bearer_auth(token)
            .json(
                &json!({"title":format!("{key}-{label}"),"agent_id":agent_id,"count":count,
                    "code":key,"instructions":label,"invocation_key":label}),
            )
            .send()
            .await
    };
    assert_eq!(
        call(&viewer, agent, 1, "denied").await?.status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        call(&editor, agent, 1, "denied").await?.status(),
        StatusCode::FORBIDDEN
    );
    sqlx::query("INSERT INTO role_privileges(role_id,privilege_id)
        SELECT a.role_id,p.id FROM assignments a CROSS JOIN privileges p WHERE a.id=$1 AND p.code='PROCESS_READ'")
        .bind(assignment).execute(&pool).await?;
    assert_eq!(
        call(&editor, i32::MAX, 1, "denied").await?.status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        call(&editor, agent, 0, "invalid").await?.status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert!(requests.lock().unwrap().is_empty());
    let created = call(&editor, agent, 1, "pick-fruit").await?;
    let status = created.status();
    let response: Value = created.json().await?;
    assert_eq!(status, StatusCode::CREATED, "{response}");
    assert_eq!(response["revision"], 1);
    let dataset: Uuid = serde_json::from_value(response["dataset_id"].clone())?;
    assert_eq!(response["dataset_uri"], format!("data://{dataset}"));
    let content: Value = sqlx::query_scalar(
        "SELECT d.content::jsonb FROM documents d JOIN assignments a ON d.owner_user_id=a.user_id
         WHERE d.id=$1 AND d.document_format='data' AND a.id=$2
         AND NOT EXISTS(SELECT FROM lab_process_tests WHERE dataset_document_id=d.id)",
    )
    .bind(dataset)
    .bind(assignment)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        content,
        json!({"synthetic":true,"cases":[{"input":{"fruit":"apple"},"expected":null,"responses":{},"files":[]}]})
    );
    {
        let sent = requests.lock().unwrap();
        assert_eq!(sent.len(), 1);
        assert!(
            sent[0].contains("pick-fruit")
                && sent[0].contains("start")
                && sent[0].contains("nodes")
        );
        assert!(!sent[0].contains("sequenceFlow"));
    }
    let replay: Value = call(&editor, agent, 1, "pick-fruit").await?.json().await?;
    assert_eq!(replay, response);
    assert_eq!(
        call(&editor, agent, 2, "wrong-count").await?.status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        call(&editor, agent, 1, "change-revision").await?.status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM documents WHERE title LIKE $1")
            .bind(format!("{key}-%"))
            .fetch_one(&pool)
            .await?,
        1
    );
    let many = call(&editor, agent, 21, "many-fruits").await?;
    assert_eq!(many.status(), StatusCode::CREATED);
    let dataset = many.json::<Value>().await?["dataset_id"].clone();
    assert_eq!(
        sqlx::query_scalar::<_, i32>(
            "SELECT jsonb_array_length(content::jsonb->'cases') FROM documents WHERE id=$1"
        )
        .bind(serde_json::from_value::<Uuid>(dataset)?)
        .fetch_one(&pool)
        .await?,
        21
    );
    shutdown.cancel();
    server.await?;
    provider.abort();
    Ok(())
}
