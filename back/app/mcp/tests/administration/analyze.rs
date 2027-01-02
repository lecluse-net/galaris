use super::*;
use crate::app::{mcp::execution_port::analysis_read::analyze::tick, inference::{store::InferenceStore, worker}};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

pub(super) async fn exercise(
    pool: &PgPool,
    client: &Client,
    url: &str,
    token: &str,
    agent: i32,
    role: i32,
    session: &str,
    approvals: &str,
) -> Result<(), sqlx::Error> {
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let app=axum::Router::new().route("/v1/chat/completions",axum::routing::post(move |axum::Json(body):axum::Json<Value>|async move {
        let n=count.fetch_add(1,Ordering::SeqCst);
        let messages=body["messages"].to_string();
        let answer=match n {
            0=>{assert!(messages.contains("Synthetic passage 001")&&!messages.contains("Synthetic passage 500")); "Initial evidence"},
            1=>{assert!(messages.contains("Synthetic passage 500")&&!messages.contains("Synthetic passage 001")); "Final evidence"},
            2=>{assert!(messages.contains("Initial evidence")&&messages.contains("Final evidence")); "Final answer"},
            _=>panic!("A durable batch was billed twice"),
        };
        let chunk=json!({"id":"batch","object":"chat.completion.chunk","created":1,"model":"synthetic-analysis",
            "choices":[{"index":0,"delta":{"role":"assistant","content":answer},"finish_reason":null}]});
        let end=json!({"id":"batch","object":"chat.completion.chunk","created":1,"model":"synthetic-analysis",
            "choices":[{"index":0,"delta":{},"finish_reason":"stop"}],"usage":{"prompt_tokens":7,"completion_tokens":3,"total_tokens":10}});
        ([("content-type","text/event-stream")],format!("data: {chunk}\n\ndata: {end}\n\ndata: [DONE]\n\n"))
    }));
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", socket.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
    let doc = Uuid::new_v4();
    let code = format!("analysis-{}", doc.simple());
    let provider:i32=sqlx::query_scalar("INSERT INTO llm_providers(name,provider_type,base_url,api_key,max_concurrent_calls,is_active)
        VALUES($1,'openai_compatible',$2,'synthetic-key',1,true) RETURNING id").bind(&code).bind(endpoint).fetch_one(pool).await?;
    let model:i32=sqlx::query_scalar("INSERT INTO llms(llm_provider_id,code,llm_name,label,cost_per_input_token,cost_per_output_token)
        VALUES($1,$2,'synthetic-analysis','Fixture model',1000,2000) RETURNING id").bind(provider).bind(&code).fetch_one(pool).await?;
    let profile: i32 = sqlx::query_scalar(
        "INSERT INTO llm_profiles(code,label,created_at,updated_at,document_llm_id)
        VALUES($1,'Synthetic',now(),now(),$2) RETURNING id",
    )
    .bind(&code)
    .bind(model)
    .fetch_one(pool)
    .await?;
    let previous: Option<i32> = sqlx::query_scalar("SELECT profile_id FROM agents WHERE id=$1")
        .bind(agent)
        .fetch_one(pool)
        .await?;
    sqlx::query("UPDATE agents SET profile_id=$2 WHERE id=$1")
        .bind(agent)
        .bind(profile)
        .execute(pool)
        .await?;
    sqlx::query("INSERT INTO share_configs(id,resource_kind) VALUES($1,'document')")
        .bind(doc)
        .execute(pool)
        .await?;
    let source = (1..=500)
        .map(|i| format!("<p>Synthetic passage {i:03}. {}</p>", "text ".repeat(35)))
        .collect::<String>();
    sqlx::query("INSERT INTO documents(id,share_id,share_kind,title,owner_user_id,provider_code,resource_id,content,content_hash,size_bytes,created_by)
        SELECT $1,$1,'document','Synthetic',user_id,'native',$1::uuid::text,$3,encode(sha256(convert_to($3,'UTF8')),'hex'),octet_length($3),user_id FROM agents WHERE id=$2")
        .bind(doc).bind(agent).bind(source).execute(pool).await?;
    sqlx::query("INSERT INTO share_grants(id,share_id,agent_id,can_write) VALUES(gen_random_uuid(),$1,$2,false)").bind(doc).bind(agent).execute(pool).await?;
    let start = |meta: Value| {
        legacy(
            client,
            url,
            token,
            "tools/call",
            json!({"name":"document_analyze","arguments":{
        "uri":format!("document://{doc}"),"question":"What was reported?","max_calls":3,"idempotency_key":code},"_meta":meta}),
        )
    };
    let pending = response(start(json!({})), StatusCode::OK).await;
    let meta = &pending["result"]["_meta"];
    let ticket = meta["galaris.authorization/v1"]["request_id"]
        .as_str()
        .expect(&pending.to_string());
    assert_eq!(
        response(
            client
                .post(format!("{approvals}/{ticket}/answer"))
                .bearer_auth(session)
                .json(&json!({"approved":true})),
            StatusCode::OK
        )
        .await["accepted"],
        true
    );
    let admitted = response(start(meta.clone()), StatusCode::OK).await;
    assert_eq!(
        admitted["result"]["structuredContent"]["status"], "queued",
        "{admitted}"
    );
    let id: Uuid =
        serde_json::from_value(admitted["result"]["structuredContent"]["run_id"].clone()).unwrap();
    assert_eq!(
        response(start(meta.clone()), StatusCode::OK).await["result"],
        admitted["result"]
    );
    for n in 0..3 {
        let store = InferenceStore::new(pool.clone());
        tick(pool, &store).await.unwrap();
        tick(pool, &store).await.unwrap();
        let batch = Uuid::new_v5(&id, format!("document-batch:{n}").as_bytes());
        for _ in 0..2 {
            worker::execute(
                batch,
                &store,
                pool,
                None,
                &tokio_util::sync::CancellationToken::new(),
            )
            .await
            .unwrap();
        }
        let status: String = sqlx::query_scalar("SELECT status FROM llm_inferences WHERE id=$1")
            .bind(batch)
            .fetch_one(pool)
            .await?;
        assert_eq!(status, "completed");
        tick(pool, &store).await.unwrap();
    }
    let get = || {
        legacy(
            client,
            url,
            token,
            "tools/call",
            json!({"name":"document_analysis_get","arguments":{"run_id":id}}),
        )
    };
    let result = response(get(), StatusCode::OK).await;
    assert_eq!(
        result["result"]["structuredContent"]["output"]["answer"], "Final answer",
        "{result}"
    );
    let coverage = &result["result"]["structuredContent"]["output"]["coverage"];
    assert_eq!(coverage["expected_batches"], 2);
    assert_eq!(coverage["completed_batches"], 2);
    let (checkpoint, output): (Value, Value) = sqlx::query_as(
        "SELECT checkpoint,output FROM llm_document_analyses WHERE id=$1",
    )
    .bind(id)
    .fetch_one(pool)
    .await?;
    assert!(!checkpoint.to_string().contains("Initial evidence"));
    assert!(!checkpoint.to_string().contains("Final evidence"));
    assert!(!output.to_string().contains("Final answer"));
    assert!(result["result"]["structuredContent"]["output"].get("answer_digest").is_none());
    // A missing or corrupt receipt must never fall back to an inline answer.
    let mut corrupt = output.clone();
    corrupt["answer_digest"] = json!("0".repeat(64));
    let mut missing = output.clone();
    missing.as_object_mut().unwrap().remove("answer_digest");
    let mut forged = missing.clone();
    forged["answer"] = json!("Forged answer");
    let mut mixed = output.clone();
    mixed["answer"] = json!("Forged answer");
    for changed in [corrupt, missing, forged, mixed] {
        sqlx::query("UPDATE llm_document_analyses SET output=$2 WHERE id=$1")
            .bind(id)
            .bind(changed)
            .execute(pool)
            .await?;
        let denied = response(get(), StatusCode::OK).await;
        assert_eq!(denied["result"]["isError"], true, "{denied}");
        assert!(!denied.to_string().contains("Forged answer"));
    }
    sqlx::query("UPDATE llm_document_analyses SET output=$2 WHERE id=$1")
        .bind(id)
        .bind(output)
        .execute(pool)
        .await?;
    tick(pool, &InferenceStore::new(pool.clone()))
        .await
        .unwrap();
    assert_eq!(
        response(get(), StatusCode::OK).await["result"],
        result["result"]
    );
    assert_eq!(calls.load(Ordering::SeqCst), 3);
    let (billed, tokens): (i64, i64) = sqlx::query_as(
        "SELECT count(*),sum(total_tokens) FROM llm_calls WHERE agent_id=$1 AND llm_id=$2
         AND process_run_id IS NULL AND purpose='document.analysis' AND status='completed'",
    )
    .bind(agent)
    .bind(model)
    .fetch_one(pool)
    .await?;
    assert_eq!((billed, tokens), (3, 30));
    let chart = response(legacy(client,url,token,"tools/call",
        json!({"name":"document_chart","arguments":{"chart_type":"bar","rows":[{"label":"A","value":2}]}})),StatusCode::OK).await;
    let rendered: Value =
        serde_json::from_str(chart["result"]["content"][0]["text"].as_str().unwrap())
            .expect(&chart.to_string());
    assert!(
        rendered["html"]
            .as_str()
            .unwrap()
            .starts_with("<figure data-galaris-chart=")
    );
    let history = || {
        legacy(
            client,
            url,
            token,
            "tools/call",
            json!({"name":"document_revision_list","arguments":{"document_id":format!("document://{doc}"),"limit":1}}),
        )
    };
    for (number, content) in [(1, "before"), (2, "draft"), (3, "after")] {
        sqlx::query("INSERT INTO document_revisions(id,document_id,revision,provider_code,resource_id,content,
            content_hash,document_content_version,content_type,media_type,title,author_user_id)
            SELECT gen_random_uuid(),id,$2,provider_code,resource_id,$3,encode(sha256(convert_to($3,'UTF8')),'hex'),
                $4,'text',media_type,title,owner_user_id FROM documents WHERE id=$1")
            .bind(doc).bind(number).bind(content).bind(number!=2).execute(pool).await?;
    }
    let page = response(history(), StatusCode::OK).await;
    let data: Value = serde_json::from_str(page["result"]["content"][0]["text"].as_str().unwrap())
        .expect(&page.to_string());
    assert_eq!(data["total"], 2);
    assert_eq!(data["has_more"], true);
    assert_eq!(data["items"][0]["revision"], 3);
    for hidden in ["author_user_id", "author_agent_id", "work_id"] {
        assert!(data["items"][0].get(hidden).is_none());
    }
    let compare = |n: i32| {
        legacy(
            client,
            url,
            token,
            "tools/call",
            json!({"name":"document_revision_compare","arguments":{
        "document_id":format!("document://{doc}"),"before_revision":n,"after_revision":3}}),
        )
    };
    let comparison = response(compare(1), StatusCode::OK).await;
    let data: Value =
        serde_json::from_str(comparison["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(data["content_changed"], true);
    assert_eq!(data["comparison"], "content_hash");
    assert_eq!(
        response(compare(2), StatusCode::OK).await["result"]["isError"],
        true
    );
    let sharing = || {
        legacy(
            client,
            url,
            token,
            "tools/call",
            json!({"name":"document_sharing","arguments":{
        "document_id":doc,"kind":"user","limit":1}}),
        )
    };
    // Human ownership never delegates grant inspection to the reading agent.
    assert_eq!(
        response(sharing(), StatusCode::OK).await["result"]["isError"],
        true
    );
    sqlx::query("DELETE FROM share_grants WHERE share_id=$1")
        .bind(doc)
        .execute(pool)
        .await?;
    assert_eq!(
        response(get(), StatusCode::OK).await["result"]["isError"],
        true
    );
    assert_eq!(
        response(history(), StatusCode::OK).await["result"]["isError"],
        true
    );
    assert_eq!(
        response(compare(1), StatusCode::OK).await["result"]["isError"],
        true
    );
    sqlx::query("UPDATE documents SET owner_user_id=NULL,owner_agent_id=$2 WHERE id=$1")
        .bind(doc)
        .bind(agent)
        .execute(pool)
        .await?;
    assert_eq!(
        response(sharing(), StatusCode::OK).await["result"]["isError"],
        true
    );
    sqlx::query(
        "INSERT INTO share_grants(id,share_id,user_id,can_write)
        SELECT gen_random_uuid(),$1,user_id,false FROM agents WHERE id=$2",
    )
    .bind(doc)
    .bind(agent)
    .execute(pool)
    .await?;
    let result = response(sharing(), StatusCode::OK).await;
    let policy: Value =
        serde_json::from_str(result["result"]["content"][0]["text"].as_str().unwrap())
            .expect(&result.to_string());
    assert_eq!(policy["owner"]["id"], agent);
    assert_eq!(policy["can_manage"], true);
    assert!(policy["options"].as_array().unwrap().len() <= 1);
    assert!(
        policy["options"]
            .as_array()
            .unwrap()
            .iter()
            .all(|v| v["kind"] == "user")
    );
    assert_eq!(policy["grants"][0]["kind"], "user");
    let edit=sqlx::query("INSERT INTO role_privileges(role_id,privilege_id) SELECT $1,id FROM privileges WHERE code='DOCUMENT_EDIT' ON CONFLICT DO NOTHING")
        .bind(role).execute(pool).await?.rows_affected();
    Box::pin(super::data::exercise(
        pool, client, url, token, agent, session, approvals,
    ))
    .await?;
    let share = |meta: Value| {
        legacy(
            client,
            url,
            token,
            "tools/call",
            json!({"name":"document_share","arguments":{
        "document_id":doc,"user_id":policy["grants"][0]["id"],"access":"edit",
        "expected_lock_version":policy["lock_version"]},"_meta":meta}),
        )
    };
    let asked = response(share(json!({})), StatusCode::OK).await;
    let approval = &asked["result"]["_meta"];
    let change = approval["galaris.authorization/v1"]["request_id"]
        .as_str()
        .expect(&asked.to_string());
    let writable = || {
        sqlx::query_scalar::<_, bool>("SELECT can_write FROM share_grants WHERE share_id=$1")
            .bind(doc)
            .fetch_one(pool)
    };
    assert!(!writable().await?);
    assert_eq!(
        response(
            client
                .post(format!("{approvals}/{change}/answer"))
                .bearer_auth(session)
                .json(&json!({"approved":true})),
            StatusCode::OK
        )
        .await["accepted"],
        true
    );
    let completed = response(share(approval.clone()), StatusCode::OK).await;
    assert_eq!(completed["result"]["isError"], false, "{completed}");
    assert!(writable().await?);
    let output: Value =
        serde_json::from_str(completed["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert!(output.get("options").is_none());
    assert_eq!(
        output["lock_version"],
        policy["lock_version"].as_i64().unwrap() + 1
    );
    assert_eq!(
        response(share(approval.clone()), StatusCode::OK).await["result"],
        completed["result"]
    );
    assert_eq!(
        response(share(json!({})), StatusCode::OK).await["result"]["isError"],
        true
    );
    sqlx::query("DELETE FROM service_action_authorizations WHERE id=$1")
        .bind(Uuid::parse_str(change).unwrap())
        .execute(pool)
        .await?;
    if edit > 0 {
        sqlx::query("DELETE FROM role_privileges WHERE role_id=$1 AND privilege_id=(SELECT id FROM privileges WHERE code='DOCUMENT_EDIT')").bind(role).execute(pool).await?;
    }
    sqlx::query("DELETE FROM share_grants WHERE share_id=$1")
        .bind(doc)
        .execute(pool)
        .await?;
    sqlx::query("UPDATE agents SET profile_id=$2 WHERE id=$1")
        .bind(agent)
        .bind(previous)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM service_action_authorizations WHERE id=$1")
        .bind(Uuid::parse_str(ticket).unwrap())
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM llm_document_analyses WHERE id=$1")
        .bind(id)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM documents WHERE id=$1")
        .bind(doc)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM share_configs WHERE id=$1")
        .bind(doc)
        .execute(pool)
        .await?;
    let batches = [
        Uuid::new_v5(&id, b"document-batch:0"),
        Uuid::new_v5(&id, b"document-batch:1"),
        Uuid::new_v5(&id, b"document-batch:2"),
    ];
    sqlx::query("DELETE FROM llm_execution_states WHERE inference_id=ANY($1)")
        .bind(&batches[..])
        .execute(pool)
        .await?;
    for statement in [
        "DELETE FROM llm_calls WHERE inference_attempt_id IN (SELECT id FROM llm_inference_attempts WHERE inference_id=ANY($1))",
        "DELETE FROM llm_inference_attempts WHERE inference_id=ANY($1)",
        "DELETE FROM llm_inferences WHERE id=ANY($1)",
    ] {
        assert_eq!(
            sqlx::query(statement)
                .bind(&batches[..])
                .execute(pool)
                .await?
                .rows_affected(),
            3
        );
    }
    server.abort();
    Ok(())
}
