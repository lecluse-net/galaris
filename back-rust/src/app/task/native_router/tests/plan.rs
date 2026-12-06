use std::sync::Mutex;

use super::*;

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_task_http_plan_runs_one_leaf_and_synthesizes_the_parent() {
    let pool = PgPoolOptions::new()
        .max_connections(12)
        .connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test"
    );
    let fixture = Uuid::new_v4().simple();
    let (owner, email) = user(&pool, &format!("plan-owner-{fixture}"), "en").await;
    let role = role(&pool, &format!("plan-edit-{fixture}")).await;
    sqlx::query(
        "INSERT INTO public.role_privileges (role_id,privilege_id)
        SELECT $1,id FROM public.privileges WHERE code='TASK_EDIT'",
    )
    .bind(role)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO public.assignments (user_id,role_id,is_default) VALUES($1,$2,true)")
        .bind(owner)
        .bind(role)
        .execute(&pool)
        .await
        .unwrap();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_url = format!("http://{}/v1", listener.local_addr().unwrap());
    let observed = Arc::new(Mutex::new(Vec::new()));
    let provider_app = Router::new()
        .route("/v1/chat/completions", post(model))
        .with_state(observed.clone());
    let upstream = tokio::spawn(async move { axum::serve(listener, provider_app).await.unwrap() });
    let provider: i32 = sqlx::query_scalar(
        "INSERT INTO public.llm_providers(name,base_url,max_concurrent_calls)
        VALUES($1,$2,2) RETURNING id",
    )
    .bind(format!("Synthetic plan {fixture}"))
    .bind(upstream_url)
    .fetch_one(&pool)
    .await
    .unwrap();
    let models: Vec<i32> = sqlx::query_scalar(
        "INSERT INTO public.llms
        (llm_provider_id,code,llm_name,label,cost_per_input_token,cost_per_output_token)
        VALUES($1,$2,'fixture-plan-low','Synthetic low',1000,2000),
              ($1,$3,'fixture-plan-standard','Synthetic standard',1000,2000),
              ($1,$4,'fixture-plan-high','Synthetic high',1000,2000) RETURNING id",
    )
    .bind(provider)
    .bind(format!("plan-low-{fixture}"))
    .bind(format!("plan-standard-{fixture}"))
    .bind(format!("plan-high-{fixture}"))
    .fetch_all(&pool)
    .await
    .unwrap();
    let profile: i32 = sqlx::query_scalar(
        "INSERT INTO public.llm_profiles
        (code,label,created_at,updated_at,text_low_llm_id,text_standard_llm_id,text_high_llm_id)
        VALUES($1,'Synthetic plan',now(),now(),$2,$3,$4) RETURNING id",
    )
    .bind(format!("plan-profile-{fixture}"))
    .bind(models[0])
    .bind(models[1])
    .bind(models[2])
    .fetch_one(&pool)
    .await
    .unwrap();
    let title: i32 = sqlx::query_scalar(
        "INSERT INTO public.titles(label,gender)
        VALUES('Synthetic','F') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let agent: i32 = sqlx::query_scalar(
        "INSERT INTO public.agents
        (code,user_id,title_id,first_name,last_name,agent_driver,profile_id)
        VALUES($1,$2,$3,'Synthetic','Planner','internal',$4) RETURNING id",
    )
    .bind(format!("plan-agent-{fixture}"))
    .bind(owner)
    .bind(title)
    .bind(profile)
    .fetch_one(&pool)
    .await
    .unwrap();
    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".to_owned());
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let key = params::auth_key(&pool, &encryption).await.unwrap();
    let token = token(owner, &email, role, &key);
    let shutdown = CancellationToken::new();
    let state = AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: Some(encryption.clone()),
        shutdown: shutdown.clone(),
    };
    let http = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/api/tasks", http.local_addr().unwrap());
    let server =
        tokio::spawn(async move { axum::serve(http, routes().with_state(state)).await.unwrap() });
    let task_worker = tokio::spawn(native_text::serve(
        pool.clone(),
        Some(encryption.clone()),
        shutdown.clone(),
    ));
    let inference_worker = tokio::spawn(worker::serve(
        pool.clone(),
        Some(encryption),
        shutdown.clone(),
    ));
    let transport = provider_transport().unwrap();
    let client = transport.inner().unwrap();

    let task_base = &base;
    let task_token = &token;
    let execute = |label, objective| async move {
        let base = task_base;
        let token = task_token;
        let response = client
            .post(base.as_str())
            .bearer_auth(&token)
            .header(CONTENT_TYPE, "application/json")
            .header("X-Editorial-Profile-Version", "1")
            .body(json!({"label":label,"objective":objective,"agent_id":agent}).to_string())
            .send()
            .await
            .unwrap();
        let status = response.status();
        let body = response.text().await.unwrap();
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let draft: Value = serde_json::from_str(&body).unwrap();
        let id: Uuid = serde_json::from_value(draft["id"].clone()).unwrap();
        let response = client
            .post(format!("{base}/{id}/run"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap();
        let status = response.status();
        let body = response.text().await.unwrap();
        assert_eq!(status, StatusCode::OK, "{body}");
        tokio::time::timeout(Duration::from_secs(25), async {
            loop {
                let response = client
                    .get(format!("{base}/{id}/full"))
                    .bearer_auth(&token)
                    .send()
                    .await
                    .unwrap();
                let status = response.status();
                let body = response.text().await.unwrap();
                assert_eq!(status, StatusCode::OK, "{body}");
                let task: Value = serde_json::from_str(&body).unwrap();
                if matches!(task["status"].as_str(), Some("SUCCESS" | "ERROR")) {
                    break (id, task);
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .expect("Task reached its durable terminal result")
    };
    let (parent, task) = execute(
        "Synthetic single-leaf plan",
        "<p>Complete the synthetic plan.</p>",
    )
    .await;
    assert_eq!(task["status"], "SUCCESS", "{task}");
    assert_eq!(task["dispatch_result"]["decision"]["route"], "PLAN");
    assert_eq!(task["plan"]["cursor"], 1);
    assert_eq!(
        task["execution_result"]["result"],
        "Synthetic plan final answer"
    );
    assert!((task["cost"].as_f64().unwrap() - 0.052).abs() < 1e-9);
    assert!((task["execution_result"]["cost"].as_f64().unwrap() - 0.026).abs() < 1e-9);
    let child: Uuid =
        serde_json::from_value(task["execution_result"]["metadata"]["child_task_ids"][0].clone())
            .unwrap();
    let journal:Vec<(Uuid,String,i32)> = sqlx::query_as(
        "SELECT task_id,purpose,llm_id FROM public.llm_calls WHERE task_id=ANY($1) ORDER BY started_at")
        .bind(&[parent,child][..]).fetch_all(&pool).await.unwrap();
    assert_eq!(
        journal,
        vec![
            (parent, "agent.dispatch".into(), models[0]),
            (parent, "agent.planning".into(), models[2]),
            (child, "agent.exec".into(), models[1]),
            (parent, "agent.synthesis".into(), models[2])
        ]
    );
    let former_limit: Option<Option<String>> =
        sqlx::query_scalar("SELECT value FROM public.params WHERE name='TASK_PLAN_MAX_LEAVES'")
            .fetch_optional(&pool)
            .await
            .unwrap();
    sqlx::query(
        "INSERT INTO public.params(name,value) VALUES('TASK_PLAN_MAX_LEAVES','2')
         ON CONFLICT(name) DO UPDATE SET value=EXCLUDED.value",
    )
    .execute(&pool)
    .await
    .unwrap();
    for (label, objective, planning_calls) in [
        (
            "Synthetic plan above the supported sequence size",
            "<p>Three-leaf fixture.</p>",
            3,
        ),
        (
            "Synthetic unsupported plan with tools",
            "<p>Toolful leaf fixture.</p>",
            1,
        ),
    ] {
        let (unsupported, task) = execute(label, objective).await;
        assert_eq!(task["status"], "ERROR", "{task}");
        assert!(task["plan"].is_null());
        assert!(
            (task["cost"].as_f64().unwrap() - 0.013 * (planning_calls + 1) as f64).abs() < 1e-9
        );
        let frozen_cap: Value = sqlx::query_scalar(
            "SELECT data#>'{agent_run,planning_limits,max_leaves}'
             FROM public.task_attempts WHERE task_id=$1 AND phase='PLAN'",
        )
        .bind(unsupported)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(frozen_cap, 2);
        let children: i64 =
            sqlx::query_scalar("SELECT count(*) FROM public.tasks WHERE parent_id=$1")
                .bind(unsupported)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(children, 0);
        let purposes: Vec<String> = sqlx::query_scalar(
            "SELECT purpose FROM public.llm_calls WHERE task_id=$1 ORDER BY started_at",
        )
        .bind(unsupported)
        .fetch_all(&pool)
        .await
        .unwrap();
        let expected = ["agent.dispatch"]
            .into_iter()
            .chain(std::iter::repeat_n(
                "agent.planning",
                planning_calls as usize,
            ))
            .collect::<Vec<_>>();
        assert_eq!(purposes, expected);
    }
    if let Some(value) = former_limit {
        sqlx::query("UPDATE public.params SET value=$1 WHERE name='TASK_PLAN_MAX_LEAVES'")
            .bind(value)
            .execute(&pool)
            .await
            .unwrap();
    } else {
        sqlx::query("DELETE FROM public.params WHERE name='TASK_PLAN_MAX_LEAVES'")
            .execute(&pool)
            .await
            .unwrap();
    }

    {
        let calls = observed.lock().unwrap();
        assert_eq!(calls.len(), 10);
        assert_eq!(calls[3]["temperature"], 0.2);
        let synthesis = calls[3]["messages"].as_array().unwrap().last().unwrap()["content"].clone();
        assert!(
            synthesis
                .as_str()
                .unwrap()
                .contains("### Synthetic leaf\nSynthetic leaf result")
        );
        assert!(calls[3]["tools"].is_null() || calls[3]["tools"] == json!([]));
    }
    shutdown.cancel();
    task_worker.await.unwrap();
    inference_worker.await.unwrap();
    server.abort();
    upstream.abort();
}

async fn model(
    State(observed): State<Arc<Mutex<Vec<Value>>>>,
    Json(request): Json<Value>,
) -> impl IntoResponse {
    let model = request["model"].as_str().unwrap();
    let planning_messages = request["messages"].to_string();
    let above_limit = planning_messages.contains("Three-leaf fixture");
    let toolful = planning_messages.contains("Toolful leaf fixture");
    let tool = request["tools"][0]["function"]["name"].as_str();
    let (delta, reason) = if let Some(tool) = tool {
        let arguments = if model == "fixture-plan-low" {
            json!({"route":"PLAN","effort":"high","organization":"direct","language":"en"})
        } else {
            assert_eq!(model, "fixture-plan-high");
            let tools = if toolful {
                vec!["file_read"]
            } else {
                Vec::new()
            };
            let leaf = json!({"requirement_ids":["demand"],"label":"Synthetic leaf",
                "objective":"<p>Term of the synthetic plan.</p>","effort":"standard","tools":tools,
                "steps":[],"item_count":1,"item_work":"substantial","collection":null});
            let leaves = if above_limit {
                vec![leaf.clone(), leaf.clone(), leaf]
            } else {
                vec![leaf]
            };
            json!({"steps":leaves})
        };
        (
            json!({"role":"assistant","tool_calls":[{"index":0,"id":"plan_fixture_tool","type":"function",
            "function":{"name":tool,"arguments":arguments.to_string()}}]}),
            "tool_calls",
        )
    } else {
        let content = if model == "fixture-plan-standard" {
            "Synthetic leaf result"
        } else {
            assert_eq!(model, "fixture-plan-high");
            "Synthetic plan final answer"
        };
        (json!({"role":"assistant","content":content}), "stop")
    };
    let first = json!({"id":"plan_fixture","object":"chat.completion.chunk","created":1,
        "model":model,"choices":[{"index":0,"delta":delta,"finish_reason":null}]});
    let end = json!({"id":"plan_fixture","object":"chat.completion.chunk","created":1,
        "model":model,"choices":[{"index":0,"delta":{},"finish_reason":reason}],
        "usage":{"prompt_tokens":7,"completion_tokens":3,"total_tokens":10}});
    observed.lock().unwrap().push(request);
    (
        [(CONTENT_TYPE, "text/event-stream")],
        format!("data: {first}\n\ndata: {end}\n\ndata: [DONE]\n\n"),
    )
}
