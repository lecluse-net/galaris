use super::*;
use crate::{
    app::lab::{
        catalogue::REGISTRY,
        routes::tests::{reader, serve},
    },
    core::params::crypto::Encryption,
};
use axum::{
    Json, Router,
    extract::State,
    http::{StatusCode, header::CONTENT_TYPE},
    routing::post,
};
use serde_json::json;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

#[derive(Default)]
struct Calls {
    candidates: AtomicUsize,
    judgments: AtomicUsize,
}

// Only replace the provider. Both structured response styles pass through
// the real LLM transport, accounting and schema validation.
async fn complete(
    State(calls): State<Arc<Calls>>,
    Json(request): Json<Value>,
) -> ([(axum::http::HeaderName, &'static str); 1], String) {
    let model = request["model"].as_str().unwrap();
    let output = match model {
        "lab-candidate" => {
            calls.candidates.fetch_add(1, Ordering::SeqCst);
            json!({"lessons":[]})
        }
        "lab-judge" => {
            let attempt = calls.judgments.fetch_add(1, Ordering::SeqCst);
            let rubric = &REGISTRY
                .iter()
                .find(|row| row["key"] == "outcome_reflection")
                .unwrap()["rubric"];
            let mut dimensions=rubric["dimensions"].as_array().unwrap().iter().map(|d|
                json!({"code":d["code"],"score_percent":85,"assessment":"Consistent with the evidence."})
            ).collect::<Vec<_>>();
            // First response is structurally valid but omits one required dimension.
            if attempt == 0 {
                dimensions.pop();
            }
            json!({"dimensions":dimensions,"confidence_percent":90,"explanation":"No unsupported lessons.",
                "strengths":[],"weaknesses":[],"critical_failures":[]})
        }
        _ => panic!("unexpected Lab model"),
    };
    chunks(&request, output)
}

pub(crate) fn chunks(
    request: &Value,
    output: Value,
) -> ([(axum::http::HeaderName, &'static str); 1], String) {
    let model = request["model"].as_str().unwrap();
    let (delta, reason) = if let Some(tool) = request["tools"][0]["function"]["name"].as_str() {
        (
            json!({"role":"assistant","tool_calls":[{"index":0,"id":"lab-result","type":"function",
            "function":{"name":tool,"arguments":output.to_string()}}]}),
            "tool_calls",
        )
    } else {
        (
            json!({"role":"assistant","content":output.to_string()}),
            "stop",
        )
    };
    let id = Uuid::new_v4();
    let first = json!({"id":id,"object":"chat.completion.chunk","created":1,"model":model,
        "choices":[{"index":0,"delta":delta,"finish_reason":null}]});
    let last = json!({"id":id,"object":"chat.completion.chunk","created":1,"model":model,
        "choices":[{"index":0,"delta":{},"finish_reason":reason}],
        "usage":{"prompt_tokens":7,"completion_tokens":3,"total_tokens":10}});
    (
        [(CONTENT_TYPE, "text/event-stream")],
        format!("data: {first}\n\ndata: {last}\n\ndata: [DONE]\n\n"),
    )
}

async fn check_recovery(pool: &PgPool, run: Uuid) -> Result<(), sqlx::Error> {
    let work = claims::claim_next_run(pool, Some(run)).await?.work.unwrap();
    assert!(owns(&mut *pool.acquire().await?, run, work.token).await?);
    sqlx::query(
        "UPDATE lab_evaluation_runs SET lease_expires_at=now()+interval '60 seconds' WHERE id=$1",
    )
    .bind(run)
    .execute(pool)
    .await?;
    let replace = async {
        loop {
            let replaced=sqlx::query(
                "UPDATE lab_evaluation_runs SET lease_token=gen_random_uuid(),lease_expires_at=now()-interval '1 second'
                 WHERE id=$1 AND lease_expires_at>now()+interval '10 minutes'"
            ).bind(run).execute(pool).await?;
            if replaced.rows_affected() == 1 {
                return Ok::<_, sqlx::Error>(());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(5), async {
        tokio::try_join!(keep_lease(pool, &work, Duration::from_millis(15)), replace)
    })
    .await
    .expect("lease should be renewed then lost")?;
    assert!(!owns(&mut *pool.acquire().await?, run, work.token).await?);
    Ok(())
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_lab_worker_recovers_and_rejudges_without_rerunning_candidate()
-> Result<(), Box<dyn std::error::Error>> {
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await?,
        "rust_test"
    );
    let (token, _) = reader(&pool, "OUTCOME_REFLECTION_EVALUATION_EDIT").await;
    let dataset = Uuid::new_v4();
    let calls = Arc::new(Calls::default());
    let upstream = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let host = format!("http://{}/v1", upstream.local_addr()?);
    let mock = Router::new()
        .route("/v1/chat/completions", post(complete))
        .with_state(calls.clone());
    let provider_task = tokio::spawn(async move { axum::serve(upstream, mock).await.unwrap() });
    let provider: i32 = sqlx::query_scalar(
        "INSERT INTO llm_providers(name,base_url,max_concurrent_calls,is_active)
         VALUES($1,$2,2,true) RETURNING id",
    )
    .bind(format!("Synthetic Lab {dataset}"))
    .bind(host)
    .fetch_one(&pool)
    .await?;
    let model = async |name: &str| {
        sqlx::query_scalar::<_,i32>(
            "INSERT INTO llms(llm_provider_id,code,llm_name,label,cost_per_input_token,cost_per_output_token,pricing_updated_at)
             VALUES($1,$2,$3,$3,1000,2000,now()) RETURNING id"
        ).bind(provider).bind(format!("{name}-{dataset}")).bind(name).fetch_one(&pool).await
    };
    let candidate = model("lab-candidate").await?;
    let judge = model("lab-judge").await?;
    sqlx::query(
        r#"WITH d AS (
             INSERT INTO lab_evaluation_datasets(id,mechanism,name) VALUES($1,'outcome_reflection',$2)
             RETURNING id
           ) INSERT INTO lab_evaluation_cases(id,dataset_id,name,input_data,expected_output,readiness)
           SELECT gen_random_uuid(),id,'Synthetic result','{"variable_value":{"terminal_status":"SUCCESS"}}',
                  '{"lessons":[]}','ready' FROM d"#,
    ).bind(dataset).bind(format!("Synthetic outcome {dataset}")).execute(&pool).await?;
    let (base, shutdown, server) = serve(&pool).await;
    let _ = rustls::crypto::ring::default_provider().install_default();
    let client = reqwest::Client::builder().no_proxy().build()?;
    let post = async |path: String, body: Value| {
        let response = client
            .post(format!("{base}/outcome_reflection/{path}"))
            .bearer_auth(&token)
            .json(&body)
            .send()
            .await
            .unwrap();
        let status = response.status();
        let value: Value = response.json().await.unwrap();
        (status, value)
    };
    let (status, body) = post(
        format!("datasets/{dataset}/runs"),
        json!({"llm_id":candidate,"judge_llm_id":judge}),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    let run = Uuid::parse_str(body["id"].as_str().unwrap())?;
    check_recovery(&pool, run).await?;
    let state = AppState {
        pool: pool.clone(),
        secure_cookies: false,
        shutdown: shutdown.clone(),
        encryption: Some(Arc::new(Encryption::from_master_key(
            Some("synthetic Lab worker encryption fixture"),
            false,
        )?)),
    };
    let tick = async || {
        tokio::time::timeout(Duration::from_secs(30), process_next(&state, Some(run)))
            .await
            .expect("worker timed out")
            .unwrap()
    };
    assert_eq!(tick().await, 1);
    let (actual, error): (Option<Value>, Option<String>) =
        sqlx::query_as("SELECT actual_output,error FROM lab_evaluation_run_cases WHERE run_id=$1")
            .bind(run)
            .fetch_one(&pool)
            .await?;
    assert_eq!(actual, Some(json!({"lessons":[]})), "{error:?}");
    for pass in 1..=2_i64 {
        if pass == 2 {
            let (status, body) =
                post(format!("runs/{run}/rejudge"), json!({"judge_llm_id":judge})).await;
            assert_eq!(status, StatusCode::OK, "{body}");
        }
        assert_eq!(tick().await, 1);
        assert_eq!(tick().await, 0);
        let row:Value=sqlx::query_scalar(
            "SELECT jsonb_build_object('status',r.status,'score',r.score_percent,
                    'completed',r.completed_cases,'judged',r.judged_cases,'error',j.error,
                    'candidate_cost',r.candidate_cost,'judge_cost',r.judge_cost,
                    'records',count(*) OVER (), 'released',r.lease_token IS NULL AND r.lease_expires_at IS NULL)
             FROM lab_evaluation_runs r JOIN lab_judgment_campaigns c ON c.run_id=r.id
             JOIN lab_judgment_results j ON j.campaign_id=c.id
             WHERE r.id=$1 ORDER BY c.sequence DESC LIMIT 1"
        ).bind(run).fetch_one(&pool).await?;
        assert_eq!(row["status"], "completed", "{row}");
        assert!((row["score"].as_f64().unwrap() - 85.).abs() < 1e-6);
        assert_eq!(row["completed"], 1);
        assert_eq!(row["judged"], 1);
        assert_eq!(row["records"], pass);
        assert_eq!(row["released"], true);
        assert!(
            (row["candidate_cost"].as_f64().unwrap() - 0.013).abs() < 1e-8,
            "{row}"
        );
        assert!(
            (row["judge_cost"].as_f64().unwrap() - 0.013 * (pass + 1) as f64).abs() < 1e-8,
            "{row}"
        );
        assert_eq!(calls.candidates.load(Ordering::SeqCst), 1);
        assert_eq!(calls.judgments.load(Ordering::SeqCst), pass as usize + 1);
        // The rejected first judgment, its corrected request and the separate
        // rejudge each keep their own receipt without copying the case to SQL.
        let rows: Vec<(Value, Value)> = sqlx::query_as(
            "SELECT i.request,a.result FROM public.llm_inferences i
             JOIN public.llm_inference_attempts a ON a.inference_id=i.id
             WHERE i.authority->>'source_kind'='lab_run' AND i.authority->>'source_id'=$1",
        )
        .bind(run.to_string())
        .fetch_all(&pool)
        .await?;
        assert_eq!(rows.len(), pass as usize + 2);
        for (request, result) in rows {
            assert!(request["run_file"].is_string() && result["run_file"].is_string());
            assert!(request.get("prompt").is_none() && request.get("system_prompt").is_none());
            assert!(request.get("history").is_none_or(|history| history == &json!([])));
            assert!(result.get("structured_output").is_none() && result.get("messages").is_none());
        }
    }
    let (status, body) = post(
        format!("datasets/{dataset}/runs"),
        json!({"llm_id":candidate,"judge_llm_id":judge}),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    let broken = Uuid::parse_str(body["id"].as_str().unwrap())?;
    sqlx::query(
        "UPDATE lab_evaluation_runs SET case_snapshots=case_snapshots #- '{0,id}' WHERE id=$1",
    )
    .bind(broken)
    .execute(&pool)
    .await?;
    assert_eq!(process_next(&state, Some(broken)).await?, 1);
    assert_eq!(process_next(&state, Some(broken)).await?, 0);
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT status='failed' AND error IS NOT NULL AND lease_token IS NULL
         FROM lab_evaluation_runs WHERE id=$1",
        )
        .bind(broken)
        .fetch_one(&pool)
        .await?
    );
    assert_eq!(calls.candidates.load(Ordering::SeqCst), 1);
    shutdown.cancel();
    server.await?;
    provider_task.abort();
    Ok(())
}
