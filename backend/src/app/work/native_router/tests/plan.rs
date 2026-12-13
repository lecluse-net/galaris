use std::sync::Mutex;

use super::*;

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_work_http_plan_runs_one_leaf_and_synthesizes_the_parent() {
    planner_http(Scenario::Standard).await
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_work_http_plan_inventory_expands_verified_items_in_order() {
    planner_http(Scenario::Inventory).await
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_work_http_plan_inventory_retries_only_the_blocked_item() {
    planner_http(Scenario::Retry).await
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_work_http_plan_inventory_closes_before_next_wave() {
    planner_http(Scenario::Closing).await
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_work_http_plan_inventory_closes_unverified_discovery() {
    planner_http(Scenario::InvalidDiscovery).await
}

#[derive(Clone, Copy, PartialEq)]
enum Scenario {
    Standard,
    Inventory,
    Retry,
    Closing,
    InvalidDiscovery,
}

impl Scenario {
    fn closing(self) -> bool {
        matches!(self, Self::Closing | Self::InvalidDiscovery)
    }
}

async fn planner_http(scenario: Scenario) {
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
        SELECT $1,id FROM public.privileges WHERE code='WORK_EDIT'",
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
        .with_state((observed.clone(), scenario));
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
    // Each independent HTTP journey gets its own short-lived credential.
    let work_token = || token(owner, &email, role, &key);
    let shutdown = CancellationToken::new();
    let state = AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: Some(encryption.clone()),
        shutdown: shutdown.clone(),
    };
    let http = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/api/work", http.local_addr().unwrap());
    let server =
        tokio::spawn(async move { axum::serve(http, routes().with_state(state)).await.unwrap() });
    let work_worker = tokio::spawn(native_text::serve(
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

    let work_base = &base;
    let retry_plan = |parent: Uuid, revision: Value| async move {
        let base = work_base;
        let token = work_token();
        let url = format!("{base}/{parent}");
        for status in [StatusCode::OK, StatusCode::CONFLICT] {
            let retry = client
                .post(format!("{url}/retry"))
                .bearer_auth(&token)
                .json(&json!({"expected_revision": revision}))
                .send()
                .await
                .unwrap();
            assert_eq!(retry.status(), status, "{}", retry.text().await.unwrap());
        }
        tokio::time::timeout(Duration::from_secs(45), async {
            loop {
                let current: Value = client
                    .get(format!("{url}/full"))
                    .bearer_auth(&token)
                    .send()
                    .await
                    .unwrap()
                    .json()
                    .await
                    .unwrap();
                if matches!(current["status"].as_str(), Some("SUCCESS" | "ERROR")) {
                    break current;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .unwrap()
    };
    let execute = |label, objective| async move {
        let base = work_base;
        let token = work_token();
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
        tokio::time::timeout(Duration::from_secs(45), async {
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
                let work: Value = serde_json::from_str(&body).unwrap();
                if matches!(work["status"].as_str(), Some("SUCCESS" | "ERROR")) {
                    break (id, work);
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .expect("Work reached its durable terminal result")
    };
    let former_limit: Option<Option<String>> =
        sqlx::query_scalar("SELECT value FROM public.params WHERE name='WORK_PLAN_MAX_LEAVES'")
            .fetch_optional(&pool)
            .await
            .unwrap();
    if scenario == Scenario::Standard {
        let (parent, work) = execute(
            "Synthetic single-leaf plan",
            "<p>Complete the synthetic plan.</p>",
        )
        .await;
        assert_eq!(work["status"], "SUCCESS", "{work}");
        assert_eq!(work["dispatch_result"]["decision"]["route"], "PLAN");
        assert_eq!(work["plan"]["cursor"], 1);
        assert_eq!(
            work["execution_result"]["result"],
            "Synthetic plan final answer"
        );
        assert!((work["cost"].as_f64().unwrap() - 0.052).abs() < 1e-9);
        assert!((work["execution_result"]["cost"].as_f64().unwrap() - 0.026).abs() < 1e-9);
        let child: Uuid = serde_json::from_value(
            work["execution_result"]["metadata"]["child_work_ids"][0].clone(),
        )
        .unwrap();
        let journal:Vec<(Uuid,String,i32)> = sqlx::query_as(
        "SELECT work_id,purpose,llm_id FROM public.llm_calls WHERE work_id=ANY($1) ORDER BY started_at")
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
        sqlx::query(
            "INSERT INTO public.params(name,value) VALUES('WORK_PLAN_MAX_LEAVES','2')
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
            let (unsupported, work) = execute(label, objective).await;
            assert_eq!(work["status"], "ERROR", "{work}");
            assert!(work["plan"].is_null());
            assert!(
                (work["cost"].as_f64().unwrap() - 0.013 * (planning_calls + 1) as f64).abs() < 1e-9
            );
            let frozen_cap: Value = sqlx::query_scalar(
                "SELECT data#>'{agent_run,planning_limits,max_leaves}'
             FROM public.work_attempts WHERE work_id=$1 AND phase='PLAN'",
            )
            .bind(unsupported)
            .fetch_one(&pool)
            .await
            .unwrap();
            assert_eq!(frozen_cap, 2);
            let children: i64 =
                sqlx::query_scalar("SELECT count(*) FROM public.work WHERE parent_id=$1")
                    .bind(unsupported)
                    .fetch_one(&pool)
                    .await
                    .unwrap();
            assert_eq!(children, 0);
            let purposes: Vec<String> = sqlx::query_scalar(
                "SELECT purpose FROM public.llm_calls WHERE work_id=$1 ORDER BY started_at",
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
        if let Some(value) = &former_limit {
            sqlx::query("UPDATE public.params SET value=$1 WHERE name='WORK_PLAN_MAX_LEAVES'")
                .bind(value)
                .execute(&pool)
                .await
                .unwrap();
        } else {
            sqlx::query("DELETE FROM public.params WHERE name='WORK_PLAN_MAX_LEAVES'")
                .execute(&pool)
                .await
                .unwrap();
        }

        {
            let calls = observed.lock().unwrap();
            assert_eq!(calls.len(), 10);
            assert_eq!(calls[3]["temperature"], 0.2);
            let synthesis =
                calls[3]["messages"].as_array().unwrap().last().unwrap()["content"].clone();
            assert!(
                synthesis
                    .as_str()
                    .unwrap()
                    .contains("### Synthetic leaf\nSynthetic leaf result")
            );
            assert!(calls[3]["tools"].is_null() || calls[3]["tools"] == json!([]));
        }
        for (prompt, outcome) in [
            ("<p>Alternate method fixture.</p>", "replan"),
            ("<p>Grouped method fixture.</p>", "replan"),
            ("<p>Split method fixture.</p>", "replan"),
            ("<p>Hidden duplicate method fixture.</p>", "failed"),
            ("<p>Repeated method fixture.</p>", "failed"),
            ("<p>Unavailable method fixture.</p>", "fail"),
        ] {
            let expected = if outcome == "replan" {
                "SUCCESS"
            } else {
                "ERROR"
            };
            let (root, state) = execute("Synthetic blocked plan", prompt).await;
            assert_eq!(state["status"], expected, "{state}");
            let recovery = &state["data"]["blocked_recovery"];
            assert_eq!(recovery["status"], outcome);
            assert!(!recovery.to_string().contains("lease_token"));
            let calls:Vec<String>=sqlx::query_scalar("SELECT c.purpose FROM public.llm_calls c
            JOIN public.work w ON w.id=c.work_id WHERE w.id=$1 OR w.parent_id=$1 ORDER BY c.started_at,c.id")
            .bind(root).fetch_all(&pool).await.unwrap();
            let mut expected_calls = vec![
                "agent.dispatch",
                "agent.planning",
                "agent.exec",
                "agent.planning_recovery",
            ];
            if expected == "SUCCESS" {
                let split = prompt.contains("Split");
                assert_eq!(recovery["inserted_steps"], if split { 2 } else { 1 });
                if split {
                    expected_calls.push("agent.exec");
                    assert_eq!(
                        state["plan"]["leaf_paths"],
                        json!([[0], [1, 0], [1, 1], [2]])
                    );
                    assert_eq!(state["plan"]["steps"][2]["label"], "Verify alternative");
                }
                expected_calls.extend(["agent.exec", "agent.exec", "agent.synthesis"]);
                let suffix = if split { 3 } else { 2 };
                assert_eq!(state["plan"]["cursor"], suffix + 1);
                assert_eq!(state["plan"]["steps"][1]["label"], "Alternative route");
                assert_eq!(state["plan"]["steps"][suffix]["label"], "Original suffix");
                if prompt.contains("Grouped") {
                    let paths: Vec<Value> = sqlx::query_scalar(
                        "SELECT data->'plan_path' FROM public.work WHERE parent_id=$1 ORDER BY data->'plan_step'"
                    ).bind(root).fetch_all(&pool).await.unwrap();
                    assert_eq!(paths, [json!([0, 0]), json!([0, 1]), json!([0, 2])]);
                    assert_eq!(
                        state["plan"]["step_tree"][0]["steps"],
                        state["plan"]["steps"]
                    );
                }
            } else if outcome == "fail" {
                expected_calls.push("agent.exec");
                assert!(
                    state["execution_result"]["result"]
                        .as_str()
                        .unwrap()
                        .contains("Synthetic leaf result")
                );
            } else {
                assert!(recovery["error"].as_str().is_some_and(|s| !s.is_empty()));
            }
            assert_eq!(calls, expected_calls);
            assert!((state["cost"].as_f64().unwrap() - 0.013 * calls.len() as f64).abs() < 1e-9);
            let blocked: (String, Option<bool>) = sqlx::query_as(
                "SELECT execution_result->>'result',(data->>'plan_blocked_recovered')::boolean
            FROM public.work WHERE parent_id=$1 AND data->'plan_step'='0'",
            )
            .bind(root)
            .fetch_one(&pool)
            .await
            .unwrap();
            assert_eq!(blocked.0, "BLOCKED: Synthetic method unavailable.");
            assert_eq!(blocked.1, (expected == "SUCCESS").then_some(true));
            if outcome == "fail" {
                let refreshed = retry_plan(root, state["revision"].clone()).await;
                assert_eq!(refreshed["status"], "ERROR");
                assert_eq!(
                    refreshed["plan"]["failure_work_id"],
                    state["plan"]["failure_work_id"]
                );
                assert!((refreshed["cost"].as_f64().unwrap() - 0.078).abs() < 1e-9);
                let counts: Vec<i32> = sqlx::query_scalar(
                    "SELECT attempt_count FROM public.work WHERE parent_id=$1 ORDER BY data->'plan_step'"
                ).bind(root).fetch_all(&pool).await.unwrap();
                assert_eq!(counts, [1, 2], "the blocked operation must not be repeated");
            }
        }
        sqlx::query(
            "INSERT INTO public.services(code,label,description,connection_schema)
                 VALUES ('agent','agent','','{}') ON CONFLICT(code) DO NOTHING",
        )
        .execute(&pool)
        .await
        .unwrap();
        let account: i32 = sqlx::query_scalar(
            "INSERT INTO public.connections(service_id,agent_id,active)
        SELECT id,$1,true FROM public.services WHERE code='agent' RETURNING id",
        )
        .bind(agent)
        .fetch_one(&pool)
        .await
        .unwrap();
        let directory = "<p>Directory fixture. Read the teams and summarize.</p>";
        let (parent, state) = execute("Synthetic directory plan", directory).await;
        assert_eq!(state["status"], "SUCCESS", "{state}");
        assert!((state["cost"].as_f64().unwrap() - 0.065).abs() < 1e-9);
        let reads: Value = sqlx::query_scalar(
            "SELECT execution_result->'tools_used' FROM public.work WHERE parent_id=$1",
        )
        .bind(parent)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(reads, json!(["team_list"]));
        sqlx::query("UPDATE public.connections SET active=false WHERE id=$1")
            .bind(account)
            .execute(&pool)
            .await
            .unwrap();
        let (parent, state) = execute("Synthetic closed directory plan", directory).await;
        assert_eq!(state["status"], "ERROR", "{state}");
        assert!(
            !sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT FROM public.work WHERE parent_id=$1)"
            )
            .bind(parent)
            .fetch_one(&pool)
            .await
            .unwrap()
        );
    } else {
        let _sources = crate::app::mcp::native::install_test_documentation(
            agent,
            crate::app::documentation::Snapshots::fixture(
                std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                    .join("src/app/mcp/fixtures/documentation"),
                false,
            ),
        );
        sqlx::query(
            "INSERT INTO public.role_privileges (role_id,privilege_id)
        SELECT $1,id FROM public.privileges WHERE code='DOCUMENT_ACCESS'",
        )
        .bind(role)
        .execute(&pool)
        .await
        .unwrap();
        let sharing: i32 = sqlx::query_scalar(
            "INSERT INTO public.connections(service_id,agent_id,active)
        SELECT id,$1,true FROM public.services WHERE code='file_sharing' RETURNING id",
        )
        .bind(agent)
        .fetch_one(&pool)
        .await
        .unwrap();
        sqlx::query(
        "INSERT INTO public.connection_function_state(connection_id,function_name,enabled,state)
        VALUES($1,'file_create',true,'enabled')",
    )
    .bind(sharing)
    .execute(&pool)
    .await
    .unwrap();
        // Three items and their reconciliation require two successive waves.
        sqlx::query(
            "INSERT INTO public.params(name,value) VALUES('WORK_PLAN_MAX_LEAVES','2')
        ON CONFLICT(name) DO UPDATE SET value='2'",
        )
        .execute(&pool)
        .await
        .unwrap();
        let (parent, mut state) = execute(
            "Synthetic collection",
            if scenario.closing() {
                "<p>Collection fixture. Summarize the remaining items. Report observed results even on failure.</p>"
            } else {
                "<p>Collection fixture. Summarize the remaining items.</p>"
            },
        )
        .await;
        if let Some(value) = former_limit {
            sqlx::query("UPDATE public.params SET value=$1 WHERE name='WORK_PLAN_MAX_LEAVES'")
                .bind(value)
                .execute(&pool)
                .await
                .unwrap();
        } else {
            sqlx::query("DELETE FROM public.params WHERE name='WORK_PLAN_MAX_LEAVES'")
                .execute(&pool)
                .await
                .unwrap();
        }
        if scenario.closing() {
            let invalid = scenario == Scenario::InvalidDiscovery;
            assert_eq!(state["status"], "ERROR", "{state}");
            assert_eq!(
                state["plan"]["cursor"],
                if invalid { 1 } else { 3 },
                "{state}"
            );
            let first = state["plan"]["failure_work_id"].clone();
            assert!(first.is_string());
            assert!(
                state["feedback"]
                    .as_str()
                    .unwrap()
                    .contains("Synthetic early report")
            );
            let refresh = retry_plan(parent, state["revision"].clone()).await;
            assert_eq!(refresh["status"], "ERROR");
            assert_eq!(refresh["plan"]["failure_work_id"], first);
            let rows: Vec<(String,i32)>=sqlx::query_as(
                "SELECT label,attempt_count FROM work WHERE parent_id=$1 ORDER BY data->'plan_step'"
            ).bind(parent).fetch_all(&pool).await.unwrap();
            let (expected, cost) = if invalid {
                (
                    vec![("Inventory".to_owned(), 1), ("Reconcile".to_owned(), 2)],
                    0.078,
                )
            } else {
                (
                    vec![
                        ("Inventory".into(), 1),
                        ("First".into(), 1),
                        ("Second".into(), 1),
                        ("Reconcile".into(), 2),
                    ],
                    0.104,
                )
            };
            assert_eq!(rows, expected);
            assert!((refresh["cost"].as_f64().unwrap() - cost).abs() < 1e-9);
        } else {
            if scenario == Scenario::Retry {
                assert_eq!(state["status"], "ERROR", "{state}");
                assert_eq!(state["plan"]["cursor"], 2);
                let failed = state["plan"]["failure_work_id"]
                    .as_str()
                    .unwrap()
                    .parse::<Uuid>()
                    .unwrap();
                state = retry_plan(parent, state["revision"].clone()).await;
                let attempts: Vec<(Uuid,i32)> = sqlx::query_as(
                "SELECT id,attempt_count FROM public.work WHERE parent_id=$1 ORDER BY data->'plan_step'"
            ).bind(parent).fetch_all(&pool).await.unwrap();
                assert_eq!(attempts[2], (failed, 2));
                assert_eq!(
                    attempts.iter().map(|(_, n)| *n).collect::<Vec<_>>(),
                    [1, 1, 2, 1, 1]
                );
            }
            if state["status"] != "SUCCESS" {
                let details:Value=sqlx::query_scalar("SELECT jsonb_build_object('tools',
            (SELECT jsonb_agg(k) FROM jsonb_object_keys(a.data->'native_plan_catalogue') k),
            'limits',a.data#>'{agent_run,planning_limits}','proposal',att.result->'structured_output')
            FROM public.work_attempts a LEFT JOIN public.llm_inference_attempts att
                ON to_jsonb(att.inference_id)=a.data#>'{agent_run,planning_inference_id}'
            WHERE a.work_id=$1 AND a.phase='PLAN' ORDER BY a.attempt_number LIMIT 1")
            .bind(parent).fetch_one(&pool).await.unwrap();
                panic!(
                    "Inventory planning failed: {details}, feedback {}",
                    state["feedback"]
                );
            }
            assert_eq!(state["plan"]["cursor"], 5);
            assert_eq!(state["plan"]["inventory_revision"], 1);
            assert_eq!(state["plan"]["steps"][1]["collection_key"], "item-b");
            assert_eq!(state["plan"]["steps"][2]["collection_key"], "item-a");
            assert_eq!(state["plan"]["steps"][3]["collection_key"], "item-c");
            assert_eq!(state["plan"]["steps"][4]["label"], "Reconcile");
            let version = state["plan"]["tool_catalog_version"].as_str().unwrap();
            let rows: Vec<(String, Value, String)> = sqlx::query_as(
                "SELECT label,execution_result->'tools_used',data->>'tool_catalog_version'
         FROM public.work WHERE parent_id=$1 ORDER BY data->'plan_step'",
            )
            .bind(parent)
            .fetch_all(&pool)
            .await
            .unwrap();
            assert_eq!(rows.len(), 5);
            assert!(rows.iter().all(|(_, _, catalogue)| catalogue == version));
            assert_eq!(rows[0].1, json!(["file_create"]));
            assert!(rows[1..].iter().all(|(_, tools, _)| tools == &json!([])));
            assert_eq!(rows[4].0, "Reconcile");
            let receipt = &state["data"]["working_set"]["resources"][0];
            assert_eq!(receipt["reference"], state["plan"]["inventory_uri"]);
            assert!(receipt["metadata"]["operation_id"].is_string());
            let cost = if scenario == Scenario::Retry {
                0.130
            } else {
                0.117
            };
            assert!((state["cost"].as_f64().unwrap() - cost).abs() < 1e-9);
        }
    }
    shutdown.cancel();
    work_worker.await.unwrap();
    inference_worker.await.unwrap();
    server.abort();
    upstream.abort();
}

async fn model(
    State((observed, scenario)): State<(Arc<Mutex<Vec<Value>>>, Scenario)>,
    Json(request): Json<Value>,
) -> impl IntoResponse {
    let model = request["model"].as_str().unwrap();
    let planning_messages = request["messages"].to_string();
    let above_limit = planning_messages.contains("Three-leaf fixture");
    let toolful = planning_messages.contains("Toolful leaf fixture");
    let tool = request["tools"][0]["function"]["name"].as_str();
    let (delta, reason) = if request["tools"]
        .as_array()
        .is_some_and(|tools| tools.iter().any(|t| t["function"]["name"] == "file_create"))
    {
        assert_eq!(model, "fixture-plan-standard");
        assert_eq!(request["tools"].as_array().unwrap().len(), 2);
        let last = request["messages"].as_array().unwrap().last().unwrap();
        if last["role"] == "user" {
            let id = planning_messages
                .split("collection_work galaris://work/")
                .nth(1)
                .unwrap()
                .get(..36)
                .unwrap();
            let manifest = json!({"schema_version":"galaris.collection/v1","collection_work":format!("galaris://work/{id}"),
                "complete":true,"item_count":3,"items":[
                    {"key":"item-b","label":"First","inputs":{"name":"A & B"}},
                    {"key":"item-a","label":"Second","inputs":{"name":"C"}},
                    {"key":"item-c","label":"Third","inputs":{"name":"D"}}]});
            let args = json!({"path":"data://","name":"Synthetic inventory","content":manifest.to_string()});
            (
                json!({"role":"assistant","tool_calls":[{"index":0,"id":"create_inventory","type":"function",
                "function":{"name":"file_create","arguments":args.to_string()}}]}),
                "tool_calls",
            )
        } else {
            assert_eq!(last["role"], "tool");
            let receipt: Value = serde_json::from_str(last["content"].as_str().unwrap()).unwrap();
            assert!(receipt["uri"].as_str().unwrap().starts_with("data://"));
            // An inventory can be valid but the model can return an unrelated URI.
            let answer = if scenario == Scenario::InvalidDiscovery {
                json!({"inventory_uri":format!("data://{}",Uuid::new_v4())})
            } else {
                json!({"inventory_uri":receipt["uri"]})
            };
            (
                json!({"role":"assistant","content":answer.to_string()}),
                "stop",
            )
        }
    } else if tool == Some("team_list") {
        assert_eq!(model, "fixture-plan-standard");
        assert_eq!(request["tools"].as_array().unwrap().len(), 1);
        let last = request["messages"].as_array().unwrap().last().unwrap();
        if last["role"] == "user" {
            (
                json!({"role":"assistant","tool_calls":[{"index":0,"id":"read_directory","type":"function",
                "function":{"name":"team_list","arguments":"{}"}}]}),
                "tool_calls",
            )
        } else {
            assert_eq!(last["role"], "tool");
            assert_eq!(last["tool_call_id"], "read_directory");
            assert!(last["content"].as_str().unwrap().contains("items"));
            (
                json!({"role":"assistant","content":"Synthetic directory results"}),
                "stop",
            )
        }
    } else if let Some(tool) = tool {
        let arguments = if model == "fixture-plan-low" {
            json!({"route":"PLAN","effort":"high","organization":"direct","language":"en"})
        } else if planning_messages.contains("Collection fixture.") {
            json!({"steps":[{"requirement_ids":["demand"],"label":"Inventory","objective":"<p>Review items.</p>",
                "tools":[],"steps":[],"effort":"standard","item_count":null,"item_work":"substantial",
                "collection":{"inventory_objective":"<p>Enumerate the three synthetic items.</p>",
                    "inventory_tools":["file_read","file_create"],"item_objective":"<p>Summarize this item.</p>"}},
                {"requirement_ids":["demand"],"label":"Reconcile","objective":"<p>Reconcile synthetic reports.</p>",
                 "run_after_failure":scenario.closing(),
                 "tools":[],"steps":[],"effort":"standard","item_count":1,"item_work":"substantial","collection":null}]})
        } else if planning_messages.contains("method fixture.") {
            assert_eq!(model, "fixture-plan-high");
            let step = |label: &str, objective: &str| {
                json!({"requirement_ids":["demand"],"label":label,
                "objective":format!("<p>{objective}</p>"),"effort":"standard","tools":[],
                "steps":[],"item_count":1,"item_work":"substantial","collection":null})
            };
            let blocked = step("Blocked method", "Use the original synthetic method.");
            let report = planning_messages.contains("Unavailable method fixture.");
            if report && planning_messages.contains("Synthetic method unavailable.") {
                json!({"outcome":"FAIL","rationale":"No safe alternative.","steps":[]})
            } else if planning_messages.contains("Synthetic method unavailable.") {
                let mut alternative = if planning_messages.contains("Repeated method fixture.") {
                    blocked.clone()
                } else {
                    step(
                        "Alternative route",
                        "Derive an answer by a different method.",
                    )
                };
                let duplicate = planning_messages.contains("Hidden duplicate method fixture.");
                if duplicate || planning_messages.contains("Split method fixture.") {
                    let check = if duplicate {
                        blocked
                    } else {
                        step("Verify alternative", "Check the alternative independently.")
                    };
                    alternative = json!({"label":"Alternative group","objective":"Derive and verify.",
                        "requirement_ids":["demand"],"effort":"standard","tools":[],
                        "item_count":2,"item_work":"substantial","collection":null,"steps":[alternative,check]});
                }
                json!({"outcome":"REPLAN","rationale":"An alternative is available.","steps":[alternative]})
            } else {
                let mut suffix = step("Original suffix", "Summarize the synthetic evidence.");
                suffix["run_after_failure"] = json!(report);
                if planning_messages.contains("Grouped method fixture.") {
                    json!({"steps":[{"label":"Evidence group","objective":"Derive and summarize the evidence.",
                        "requirement_ids":["demand"],"effort":"standard","tools":[],
                        "item_count":2,"item_work":"substantial","collection":null,"steps":[blocked,suffix]}]})
                } else {
                    json!({"steps":[blocked,suffix]})
                }
            }
        } else {
            assert_eq!(model, "fixture-plan-high");
            let tools = if planning_messages.contains("Directory fixture.") {
                vec!["team_list"]
            } else if toolful {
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
        let last = request["messages"].as_array().unwrap().last().unwrap()["content"]
            .as_str()
            .unwrap();
        let content = if model == "fixture-plan-standard"
            && last.contains("Use the original synthetic method.")
        {
            "BLOCKED: Synthetic method unavailable."
        } else if model == "fixture-plan-standard"
            && matches!(scenario, Scenario::Retry | Scenario::Closing)
            && planning_messages.contains("<collection_item>")
            && planning_messages.contains("item-a")
            && !observed.lock().unwrap().iter().any(|call| {
                let text = call["messages"].to_string();
                text.contains("<collection_item>") && text.contains("item-a")
            })
        {
            "BLOCKED: Synthetic input unavailable."
        } else if model == "fixture-plan-standard"
            && scenario.closing()
            && planning_messages.contains("Reconcile synthetic reports.")
        {
            if scenario == Scenario::InvalidDiscovery {
                assert!(planning_messages.contains("Data inventory could not be verified"));
                assert!(!planning_messages.contains("Synthetic leaf result"));
            } else {
                assert!(planning_messages.contains("Synthetic input unavailable."));
                assert!(planning_messages.contains("Synthetic leaf result"));
            }
            assert!(!planning_messages.contains("inventory_uri"));
            "Synthetic early report"
        } else if model == "fixture-plan-standard" {
            if planning_messages.contains("Reconcile synthetic reports.") {
                assert!(planning_messages.matches("Synthetic leaf result").count() >= 3);
                assert!(!planning_messages.contains("inventory_uri"));
            }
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
