use super::*;
use crate::app::lab::{
    datasets::runs::analysis::tests::Benchmarks,
    routes::tests::{reader, serve_inference},
    work::analysis::tests::Scenario,
    worker::tests::chunks,
};
use axum::{Router, routing::post};
use sqlx::PgPool;
use std::sync::{Arc, Mutex};

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and exclusive profile selection"]
async fn postgres_lab_generate_expected_uses_live_profile_without_changing_the_case()
-> Result<(), Box<dyn std::error::Error>> {
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await?,
        "rust_test"
    );
    let (editor, _) = reader(&pool, "OUTCOME_REFLECTION_EVALUATION_EDIT").await;
    let (viewer, _) = reader(&pool, "OUTCOME_REFLECTION_EVALUATION_ACCESS").await;
    let (dispatch, _) = reader(&pool, "DISPATCHER_EVALUATION_EDIT").await;
    let requests = Arc::new(Mutex::new(Vec::new()));
    let work = Arc::new(Scenario::new(&pool).await?);
    let analyst = work.clone();
    let benchmarks = Arc::new(Benchmarks::seed(&pool).await?);
    let reports = benchmarks.clone();
    let seen = requests.clone();
    let upstream = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let endpoint = format!("http://{}/v1", upstream.local_addr()?);
    let mock = Router::new().route(
        "/v1/chat/completions",
        post(move |Json(body): Json<Value>| {
            let seen = seen.clone();
            let analyst = analyst.clone();
            let reports = reports.clone();
            async move {
                if body["messages"].to_string().contains("case_analyses") {
                    return chunks(&body, reports.response(&body).await);
                }
                if body["messages"].to_string().contains("## HUMAN CONTEXT") {
                    return chunks(&body, analyst.response(&body).await);
                }
                seen.lock().unwrap().push(body.clone());
                chunks(&body, json!({"lessons":[]}))
            }
        }),
    );
    let provider = tokio::spawn(async move { axum::serve(upstream, mock).await.unwrap() });
    let key = Uuid::new_v4();
    let model:i32=sqlx::query_scalar(
        "WITH p AS (INSERT INTO llm_providers(name,base_url,is_active)
         VALUES($1,$2,true) RETURNING id)
         INSERT INTO llms(llm_provider_id,code,llm_name,label,cost_per_input_token,cost_per_output_token,pricing_updated_at)
         SELECT id,$1,'synthetic-expectation',$1,1000,2000,now() FROM p RETURNING id"
    ).bind(format!("expected-{key}")).bind(&endpoint).fetch_one(&pool).await?;
    let profile: i32 = sqlx::query_scalar(
        "INSERT INTO public.llm_profiles(code,label,created_at,updated_at,text_high_llm_id)
         VALUES($1,'Synthetic expectation',now(),now(),$2) RETURNING id",
    )
    .bind(format!("profile-{key}"))
    .bind(model)
    .fetch_one(&pool)
    .await?;
    let seed = async |mechanism: &str, parameters: Value, input: Value| {
        sqlx::query_scalar::<_,Uuid>(
            "WITH d AS (INSERT INTO lab_evaluation_datasets(id,mechanism,name,parameters)
             VALUES(gen_random_uuid(),$1,$2,$3) RETURNING id)
             INSERT INTO lab_evaluation_cases(id,dataset_id,name,input_data,expected_output,source_capture,enabled)
             SELECT gen_random_uuid(),id,'Synthetic case',$4,$5,$6,false FROM d RETURNING id"
        ).bind(mechanism).bind(format!("{mechanism}-{key}")).bind(parameters).bind(input)
          .bind(json!({"private":"synthetic-oracle"})).bind(json!({"private":"synthetic-source"}))
          .fetch_one(&pool).await
    };
    let case = seed(
        "outcome_reflection",
        json!({}),
        json!({"variable_value":{"terminal_status":"SUCCESS","final_result":"Saved example"}}),
    )
    .await?;
    let fixed = seed(
        "dispatcher",
        json!({"forced_route":"PLAN","forced_effort":"high"}),
        json!({"variable_value":"Plan a garden"}),
    )
    .await?;
    let snapshot = async || {
        sqlx::query_scalar::<_, Value>("SELECT to_jsonb(c) FROM lab_evaluation_cases c WHERE id=$1")
            .bind(case)
            .fetch_one(&pool)
            .await
    };
    let original = snapshot().await?;
    let (base, shutdown, server) = serve_inference(&pool).await;
    let _ = rustls::crypto::ring::default_provider().install_default();
    let client = reqwest::Client::builder().no_proxy().build()?;
    let call = async |mechanism: &str, id: Uuid, token: &str, input: Value| {
        client
            .post(format!("{base}/{mechanism}/cases/{id}/generate-expected"))
            .bearer_auth(token)
            .json(&input)
            .send()
            .await
    };
    let previous = sqlx::query_scalar::<_, Option<String>>(
        "SELECT value FROM params WHERE name='llm_profile_id'",
    )
    .fetch_optional(&pool)
    .await?;
    sqlx::query("INSERT INTO params(name,value) VALUES('llm_profile_id',$1) ON CONFLICT(name) DO UPDATE SET value=excluded.value")
        .bind(profile.to_string()).execute(&pool).await?;
    let denied = call("outcome_reflection", case, &viewer, json!({})).await;
    let wrong = call("dispatcher", case, &dispatch, json!({})).await;
    let extra = call("outcome_reflection", case, &editor, json!({"llm_id":model})).await;
    let fixed_result = call("dispatcher", fixed, &dispatch, json!({})).await;
    let generated=call("outcome_reflection",case,&editor,json!({"input_data":{"variable_value":{"terminal_status":"SUCCESS","final_result":"Unsaved example"}}})).await;
    let work_result = work.run(&base, &client).await;
    let reports = benchmarks
        .run(&client, &base, &editor, &viewer, &dispatch)
        .await;
    if let Some(value) = previous {
        sqlx::query("UPDATE params SET value=$2 WHERE name='llm_profile_id' AND value=$1")
            .bind(profile.to_string())
            .bind(value)
            .execute(&pool)
            .await?;
    } else {
        sqlx::query("DELETE FROM params WHERE name='llm_profile_id' AND value=$1")
            .bind(profile.to_string())
            .execute(&pool)
            .await?;
    }
    shutdown.cancel();
    server.await?;
    provider.abort();
    work.verify(work_result?)?;
    benchmarks.verify(reports?, model).await?;
    assert_eq!(denied?.status(), StatusCode::FORBIDDEN);
    assert_eq!(wrong?.status(), StatusCode::NOT_FOUND);
    assert_eq!(extra?.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let fixed_result: Value = fixed_result?.json().await?;
    assert_eq!(fixed_result["output"]["route"], "PLAN", "{fixed_result}");
    assert_eq!(fixed_result["cost"].as_f64(), Some(0.));
    let generated: Value = generated?.json().await?;
    assert_eq!(generated["output"], json!({"lessons":[]}), "{generated}");
    assert_eq!(generated["llm"]["id"], model);
    assert!((generated["cost"].as_f64().unwrap() - 0.013).abs() < 1e-8);
    assert!(!generated.to_string().contains(&endpoint));
    assert_eq!(snapshot().await?, original);
    let sent = requests.lock().unwrap();
    assert_eq!(sent.len(), 1);
    let prompt = sent[0].to_string();
    assert!(prompt.contains("Unsaved example"));
    for marker in ["Saved example", "synthetic-oracle", "synthetic-source"] {
        assert!(!prompt.contains(marker));
    }
    Ok(())
}
