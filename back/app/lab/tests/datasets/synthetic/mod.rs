use super::*;
use std::time::Duration;
use crate::app::lab::{
    routes::tests::{reader, serve_inference},
    worker::tests::chunks,
};
use sqlx::PgPool;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

struct Provider {
    calls: AtomicUsize,
    pool: PgPool,
    source: Uuid,
}

async fn complete(
    State(provider): State<Arc<Provider>>,
    Json(request): Json<Value>,
) -> ([(axum::http::HeaderName, &'static str); 1], String) {
    let messages = request["messages"].to_string();
    assert!(!messages.contains("private-fixture-answer"));
    let call = provider.calls.fetch_add(1, Ordering::SeqCst);
    if call < 3 {
        assert!(messages.contains("preserve_exactly"));
        assert!(messages.contains(&provider.source.to_string()));
    } else {
        assert!(messages.contains("create_coherent_fictional_environment"));
        assert!(!messages.contains(&provider.source.to_string()));
    }
    if call == 2 {
        // A long model call must leave the original dataset editable.
        tokio::time::timeout(
            Duration::from_secs(5),
            sqlx::query("UPDATE lab_evaluation_datasets SET revision=revision+1 WHERE id=$1")
                .bind(provider.source)
                .execute(&provider.pool),
        )
        .await
        .unwrap()
        .unwrap();
    }
    let category = if call == 0 { "ambiguity" } else { "nominal" };
    let mut result = sample(category);
    if call == 4 {
        let template = result["cases"][0].clone();
        result["cases"] = Value::Array(
            (1..=21)
                .map(|i| {
                    let mut item = template.clone();
                    item["name"] = json!(format!("Observation {i}"));
                    item["input_data"]["variable_value"]["final_result"] =
                        json!(format!("Observation {i} complete."));
                    item
                })
                .collect(),
        );
    }
    chunks(&request, result)
}

fn sample(category: &str) -> Value {
    json!({
        "description":"A fictional observatory.","parameters":{},
        "cases":[{"name":" Schedule ","input_data":{"variable_value":{
            "terminal_status":"SUCCESS","final_result":"The fictional schedule was checked."
        },"context":{}},"expected_output":{"lessons":[]},"categories":[category]}]
    })
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_lab_synthetic_dataset_validates_before_publishing_reviewable_drafts()
-> Result<(), Box<dyn std::error::Error>> {
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await?,
        "rust_test"
    );
    let (editor, assignment) = reader(&pool, "OUTCOME_REFLECTION_EVALUATION_EDIT").await;
    let (viewer, _) = reader(&pool, "OUTCOME_REFLECTION_EVALUATION_ACCESS").await;
    let source = Uuid::new_v4();
    sqlx::query(
        r#"WITH d AS (
             INSERT INTO lab_evaluation_datasets(id,mechanism,name) VALUES($1,'outcome_reflection',$2)
             RETURNING id
           ) INSERT INTO lab_evaluation_cases(id,dataset_id,name,input_data,expected_output,readiness)
           SELECT gen_random_uuid(),id,'Existing case','{"variable_value":{"terminal_status":"SUCCESS"}}',
                  '{"lessons":["private-fixture-answer"]}','draft' FROM d"#,
    ).bind(source).bind(format!("Synthetic context {source}")).execute(&pool).await?;
    let provider = Arc::new(Provider {
        calls: AtomicUsize::new(0),
        pool: pool.clone(),
        source,
    });
    let upstream = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let host = format!("http://{}/v1", upstream.local_addr()?);
    let mock = Router::new()
        .route("/v1/chat/completions", post(complete))
        .with_state(provider.clone());
    let transport = tokio::spawn(async move { axum::serve(upstream, mock).await.unwrap() });
    let model:i32=sqlx::query_scalar(
        "WITH p AS (INSERT INTO llm_providers(name,base_url,max_concurrent_calls,is_active)
         VALUES($1,$2,2,true) RETURNING id)
         INSERT INTO llms(llm_provider_id,code,llm_name,label,cost_per_input_token,cost_per_output_token,pricing_updated_at)
         SELECT id,$3,'lab-synthetic','Fictional',1000,2000,now() FROM p RETURNING id"
    ).bind(format!("Drafts {source}")).bind(host).bind(format!("drafts-{source}")).fetch_one(&pool).await?;
    crate::core::tls::install_default();
    let (base, shutdown, server) = serve_inference(&pool).await;
    let client = reqwest::Client::builder().no_proxy().build()?;
    let generate = async |token: &str, body: &Value| {
        let response = client
            .post(format!("{base}/outcome_reflection/datasets/synthetic"))
            .bearer_auth(token)
            .json(body)
            .send()
            .await
            .unwrap();
        (response.status(), response.json::<Value>().await.unwrap())
    };
    let name = format!("Generated {source}");
    let mut body = json!({"name":format!(" {name} "),"llm_id":model,"count":1,"categories":["nominal","nominal"],
                        "source_dataset_id":source,"source_revision":1});
    assert_eq!(generate(&viewer, &body).await.0, StatusCode::FORBIDDEN);
    body["count"] = json!(0);
    assert_eq!(
        generate(&editor, &body).await.0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    body["count"] = json!(1);
    body["source_revision"] = json!(2);
    assert_eq!(generate(&editor, &body).await.0, StatusCode::CONFLICT);
    body["source_revision"] = json!(1);
    body["source_dataset_id"] = json!(Uuid::new_v4());
    assert_eq!(generate(&editor, &body).await.0, StatusCode::NOT_FOUND);
    body["source_dataset_id"] = json!(source);
    assert_eq!(provider.calls.load(Ordering::SeqCst), 0);
    let (status, response) = generate(&editor, &body).await;
    assert_eq!(status, StatusCode::CREATED, "{response}");
    assert_eq!(provider.calls.load(Ordering::SeqCst), 2);
    assert!(response["cost"].as_f64().unwrap() > 0.0);
    let dataset = &response["dataset"];
    assert_eq!(dataset["name"], name);
    assert_eq!(dataset["case_count"], 1);
    assert_eq!(dataset["ready_case_count"], 0);
    let saved: Value =
        sqlx::query_scalar("SELECT to_jsonb(c) FROM lab_evaluation_cases c WHERE dataset_id=$1")
            .bind(serde_json::from_value::<Uuid>(dataset["id"].clone())?)
            .fetch_one(&pool)
            .await?;
    assert_eq!(saved["name"], "Schedule");
    assert_eq!(saved["readiness"], "draft");
    assert_eq!(saved["enabled"], true);
    assert_eq!(saved["categories"], json!(["nominal"]));
    assert_eq!(
        saved["reference"]["request"]["categories"],
        json!(["nominal"])
    );
    assert_eq!(
        saved["reference"]["source_context"]["dataset_id"],
        json!(source)
    );
    assert_eq!(saved["source_capture"]["output"], json!({"lessons":[]}));
    assert_eq!(saved["source_capture"]["output"], saved["expected_output"]);
    assert_eq!(
        saved["source_capture"]["input_data"]["terminal_status"],
        "SUCCESS"
    );
    assert_eq!(
        generate(&editor, &body).await.0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(provider.calls.load(Ordering::SeqCst), 2);
    let concurrent = format!("Late {source}");
    body["name"] = json!(concurrent);
    assert_eq!(generate(&editor, &body).await.0, StatusCode::CONFLICT);
    assert_eq!(provider.calls.load(Ordering::SeqCst), 3);
    assert!(
        !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM lab_evaluation_datasets WHERE name=$1)"
        )
        .bind(concurrent)
        .fetch_one(&pool)
        .await?
    );
    let fresh = json!({"name":format!("Fresh {}",Uuid::new_v4()),"llm_id":model,
                       "count":1,"categories":["nominal"]});
    let (status, response) = generate(&editor, &fresh).await;
    assert_eq!(status, StatusCode::CREATED, "{response}");
    assert_eq!(response["dataset"]["parameters"], dataset["parameters"]);
    assert_eq!(provider.calls.load(Ordering::SeqCst), 4);
    let mut large = fresh;
    large["name"] = json!(format!("Many {}", Uuid::new_v4()));
    large["count"] = json!(21);
    let (status, response) = generate(&editor, &large).await;
    assert_eq!(status, StatusCode::CREATED, "{response}");
    assert_eq!(response["dataset"]["case_count"], 21);
    assert_eq!(provider.calls.load(Ordering::SeqCst), 5);
    // The operation may lose its lease after validation but before the
    // durable result is saved. Neither drafts nor their parent may survive.
    let deferred_name = format!("Deferred {source}");
    body["name"] = json!(deferred_name);
    body["source_revision"] = json!(2);
    let mut op = Execution {
        id: Uuid::new_v4(),
        lease: Uuid::new_v4(),
        user: sqlx::query_scalar("SELECT user_id FROM assignments WHERE id=$1")
            .bind(assignment)
            .fetch_one(&pool)
            .await?,
        agent: 1,
        model: runs::binding_model(&mut *pool.acquire().await?, model, "judge")
            .await
            .unwrap()
            .unwrap()
            .0,
        input: json!({"action":"lab_dataset_generate","mechanism":"outcome_reflection",
                      "request":body,"llm_id":model,"revisions":{"dataset_id":source,"dataset_revision":1}}),
    };
    assert!(frozen(&op.input, &op.model).is_err());
    op.input["revisions"]["dataset_revision"] = json!(2);
    let (mechanism, request) = frozen(&op.input, &op.model).unwrap();
    let mut read = pool.begin().await?;
    let generation = prepare(
        &mut read,
        mechanism,
        &request,
        &HeaderMap::new(),
        Some(&op.model),
    )
    .await
    .unwrap();
    read.commit().await?;
    assert!(!generation.prompt.contains("private-fixture-answer"));
    let drafts = content::validate(
        mechanism,
        &json!(request),
        sample("nominal"),
        generation.fixed.as_ref(),
    )
    .unwrap();
    let mut tx = pool.begin().await?;
    let result = publish_operation(
        &mut tx,
        &op,
        Prepared {
            request,
            generation,
            drafts,
            cost: 0.25,
        },
    )
    .await
    .unwrap();
    let staged = serde_json::from_value::<Uuid>(result["dataset"]["id"].clone())?;
    let staged_case: Value =
        sqlx::query_scalar("SELECT to_jsonb(c) FROM lab_evaluation_cases c WHERE dataset_id=$1")
            .bind(staged)
            .fetch_one(&mut *tx)
            .await?;
    assert_eq!(staged_case["readiness"], "draft");
    assert_eq!(staged_case["reference"]["generation_cost"], 0.25);
    assert_eq!(staged_case["reference"]["llm"]["id"], model);
    assert_eq!(staged_case["reference"]["source_context"]["revision"], 2);
    assert_eq!(staged_case["created_by"], op.user);
    sqlx::query(
        "INSERT INTO params(name,value) VALUES ('WORK_PLAN_MAX_DEPTH','3'),('WORK_PLAN_MAX_LEAVES','1')
         ON CONFLICT(name) DO UPDATE SET value=excluded.value",
    )
    .execute(&mut *tx)
    .await?;
    let single = json!({"steps":[{}]});
    let double = json!({"steps":[{},{}]});
    let question = json!({"clarification_questions":["Where?"]});
    case_edit::check_plans(&mut tx, "planner", &[&single, &question, &single])
        .await
        .unwrap();
    assert!(case_edit::check_plans(&mut tx, "planner", &[&single, &double]).await.is_err());
    sqlx::query("UPDATE params SET value='2' WHERE name='WORK_PLAN_MAX_LEAVES'")
        .execute(&mut *tx)
        .await?;
    case_edit::check_plans(&mut tx, "planner", &[&double]).await.unwrap();
    tx.rollback().await?;
    assert!(
        !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM lab_evaluation_datasets WHERE id=$1)
        OR EXISTS(SELECT FROM lab_evaluation_cases WHERE dataset_id=$1)"
        )
        .bind(staged)
        .fetch_one(&pool)
        .await?
    );
    shutdown.cancel();
    server.await?;
    transport.abort();
    Ok(())
}
