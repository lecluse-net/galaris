use std::sync::Mutex;

use tokio::sync::Semaphore;

use super::*;

const FIRST_LABEL: &str = "Draft the synthetic answer";
const FIRST_OBJECTIVE: &str = "Produce an answer for this synthetic explicit plan.";
const FIRST_RESULT: &str = "Synthetic explicit draft evidence.";
const SECOND_LABEL: &str = "Review the synthetic answer";
const SECOND_OBJECTIVE: &str = "Review the evidence from the synthetic draft.";
const SECOND_RESULT: &str = "Synthetic explicit review evidence.";
const FINAL_RESULT: &str = "The synthetic explicit plan is complete.";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Stage {
    Planning,
    First,
    Second,
    Synthesis,
}

struct Provider {
    planning_started: Semaphore,
    release_planning: Semaphore,
    calls: Mutex<Vec<Stage>>,
}

#[derive(Debug, Eq, PartialEq, sqlx::FromRow)]
struct Attempt {
    id: Uuid,
    lease_token: Uuid,
    number: i32,
    phase: String,
    status: String,
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_work_http_explicit_plan_skips_dispatch_and_reuses_the_active_attempt() {
    let pool = PgPoolOptions::new()
        .max_connections(12)
        .connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    assert_eq!(std::env::var("APP_ENV").as_deref(), Ok("test"));
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test"
    );
    let key = Uuid::new_v4().simple().to_string();
    let key = &key[..24];
    let (owner, email) = user(&pool, &format!("explicit-plan-owner-{key}"), "en").await;
    let role = role(&pool, &format!("explicit-plan-editor-{key}")).await;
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

    let provider = Arc::new(Provider {
        planning_started: Semaphore::new(0),
        release_planning: Semaphore::new(0),
        calls: Mutex::new(Vec::new()),
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_url = format!("http://{}/v1", listener.local_addr().unwrap());
    let upstream_app = Router::new()
        .route("/v1/chat/completions", post(model))
        .with_state(provider.clone());
    let upstream = tokio::spawn(async move { axum::serve(listener, upstream_app).await.unwrap() });
    let (agent, standard, high) = seed_models(&pool, owner, &upstream_url, key).await;
    let low: Option<i32> = sqlx::query_scalar(
        "SELECT p.text_low_llm_id FROM public.llm_profiles p
         JOIN public.agents a ON a.profile_id=p.id WHERE a.id=$1",
    )
    .bind(agent)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(low.is_none());

    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".to_owned());
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let signing_key = params::auth_key(&pool, &encryption).await.unwrap();
    let token = token(owner, &email, role, &signing_key);
    let shutdown = CancellationToken::new();
    let gateway =
        crate::app::inference::embedded_anthropic::fixture::gateway(&pool, &encryption, &shutdown)
            .await
            .unwrap();
    let state = AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: Some(encryption.clone()),
        shutdown: shutdown.clone(),
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/api/work", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        axum::serve(listener, routes().with_state(state))
            .await
            .unwrap()
    });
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
    let create = |effort: Option<&str>| {
        client
            .post(&base)
            .bearer_auth(&token)
            .header(CONTENT_TYPE, "application/json")
            .header("X-Editorial-Profile-Version", "1")
            .body(json!({
                "label":"Synthetic explicit plan", "objective":"<p>Complete the synthetic explicit plan with a written answer explaining the phrase “write a document”.</p>",
                "agent_id":agent,"forced_route":"PLAN","forced_effort":effort,
            }).to_string())
    };
    assert_eq!(
        create(Some("standard")).send().await.unwrap().status(),
        StatusCode::CONFLICT
    );
    let explicit_high = json_response(create(Some("high")), StatusCode::CREATED).await;
    assert_eq!(explicit_high["status"], "CREATE");
    assert_eq!(explicit_high["forced_route"], "PLAN");
    assert_eq!(explicit_high["forced_effort"], "high");
    let high_draft: Uuid = serde_json::from_value(explicit_high["id"].clone()).unwrap();
    set_high_model(&pool, agent, None).await;
    let offline = json_response(
        client.post(&base).bearer_auth(&token).header("X-Editorial-Profile-Version", "1")
            .json(&json!({"label":"Offline plan", "agent_id":agent,"forced_route":"PLAN","paused":true})),
        StatusCode::CREATED,
    ).await;
    assert_eq!(offline["paused"], true);
    assert!(offline["objective"].is_null());
    let rejected = client
        .post(format!("{base}/{high_draft}/run"))
        .bearer_auth(&token)
        .send()
        .await;
    set_high_model(&pool, agent, Some(high)).await;
    let rejected = rejected.unwrap();
    assert_eq!(rejected.status(), StatusCode::CONFLICT);
    let error = rejected.json::<Value>().await.unwrap();
    assert_eq!(error["code"], "work_model_unconfigured");
    assert!(error["detail"].as_str().unwrap().contains("High text"));
    let unchanged = json_response(
        client
            .get(format!("{base}/{high_draft}/full"))
            .bearer_auth(&token),
        StatusCode::OK,
    )
    .await;
    assert_eq!(unchanged["status"], "CREATE");
    assert_eq!(unchanged["revision"], explicit_high["revision"]);
    assert!(unchanged["dispatch_result"].is_null());
    assert!(attempts(&pool, high_draft).await.is_empty());
    let untouched: bool = sqlx::query_scalar(
        "SELECT t.attempt_count=0 AND t.lease_token IS NULL AND t.lease_expires_at IS NULL
             AND NOT EXISTS (SELECT FROM public.llm_calls c WHERE c.work_id=t.id)
             AND NOT EXISTS (SELECT FROM public.llm_inferences i
                 WHERE i.authority->>'source_kind'='work' AND i.authority->>'source_id'=t.id::text)
         FROM public.work t WHERE t.id=$1",
    )
    .bind(high_draft)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(untouched);
    assert!(provider.calls.lock().unwrap().is_empty());

    let draft = json_response(create(None), StatusCode::CREATED).await;
    assert_eq!(draft["status"], "CREATE");
    assert_eq!(draft["forced_route"], "PLAN");
    assert!(draft["forced_effort"].is_null());
    let root: Uuid = serde_json::from_value(draft["id"].clone()).unwrap();
    let run_url = format!("{base}/{root}/run");
    assert_eq!(
        client.post(&run_url).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    let launched = json_response(client.post(&run_url).bearer_auth(&token), StatusCode::OK).await;
    assert_eq!(launched["id"], json!(root));
    assert_eq!(launched["status"], "PLAN");
    assert_dispatch(&launched);

    tokio::time::timeout(Duration::from_secs(25), provider.planning_started.acquire())
        .await
        .expect("explicit PLAN reached the high-tier provider")
        .unwrap()
        .forget();
    let initial = attempts(&pool, root).await;
    let [dispatch, planning] = initial.as_slice() else {
        panic!("expected deterministic dispatch and one active planner: {initial:?}")
    };
    assert_eq!(
        (
            dispatch.number,
            dispatch.phase.as_str(),
            dispatch.status.as_str()
        ),
        (1, "CREATE", "SUCCESS")
    );
    assert_eq!(
        (
            planning.number,
            planning.phase.as_str(),
            planning.status.as_str()
        ),
        (2, "PLAN", "CLAIMED")
    );
    assert_ne!(dispatch.lease_token, planning.lease_token);
    let repeated = json_response(client.post(&run_url).bearer_auth(&token), StatusCode::OK).await;
    assert_eq!(repeated["id"], json!(root));
    assert_eq!(repeated["status"], "PLAN");
    assert_eq!(attempts(&pool, root).await, initial);
    assert_eq!(*provider.calls.lock().unwrap(), [Stage::Planning]);
    provider.release_planning.add_permits(1);

    let outcome = tokio::time::timeout(Duration::from_secs(25), async {
        loop {
            let work = json_response(
                client
                    .get(format!("{base}/{root}/full"))
                    .bearer_auth(&token),
                StatusCode::OK,
            )
            .await;
            if matches!(work["status"].as_str(), Some("SUCCESS" | "ERROR")) {
                break work;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("the explicit PLAN root reached its durable terminal result");
    assert_eq!(outcome["status"], "SUCCESS", "{outcome}");
    assert_eq!(outcome["plan"]["cursor"], 2);
    assert_dispatch(&outcome);
    assert_eq!(outcome["execution_result"]["result"], FINAL_RESULT);
    for (actual, expected) in [
        (&outcome["cost"], 0.054),
        (&outcome["plan"]["accounted_child_cost"], 0.030),
        (&outcome["execution_result"]["cost"], 0.041),
    ] {
        assert!(
            (actual.as_f64().unwrap() - expected).abs() < 1e-9,
            "expected {expected}, got {actual}"
        );
    }
    let children: Vec<(Uuid, String, String)> = sqlx::query_as(
        "SELECT id,status::text,execution_result->>'result' FROM public.work
         WHERE parent_id=$1 AND deleted_at IS NULL ORDER BY data->'plan_step'",
    )
    .bind(root)
    .fetch_all(&pool)
    .await
    .unwrap();
    let [first, second] = children.as_slice() else {
        panic!("expected two completed leaves: {children:?}")
    };
    assert_eq!((&*first.1, &*first.2), ("SUCCESS", FIRST_RESULT));
    assert_eq!((&*second.1, &*second.2), ("SUCCESS", SECOND_RESULT));
    assert_eq!(
        outcome["execution_result"]["metadata"]["child_work_ids"],
        json!([first.0, second.0])
    );
    // The gateway records the executor's parent attempt on its first event.
    // Planning and synthesis link the logical attempt directly.
    let journal: Vec<(Uuid, String, i32, bool)> = sqlx::query_as(
        "SELECT c.work_id,c.purpose,c.llm_id,COALESCE(c.status='completed' AND i.status='completed'
                AND i.request->>'purpose'=c.purpose AND i.authority->>'source_id'=c.work_id::text
                AND a.result IS NOT NULL AND a.final_sequence IS NOT NULL,false)
         FROM public.llm_calls c
         LEFT JOIN public.llm_call_events e ON e.call_id=c.id AND e.sequence=1
         LEFT JOIN public.llm_inference_attempts a ON a.id=COALESCE(
             c.inference_attempt_id,(e.payload#>>'{producer,parent,attempt_id}')::uuid)
         LEFT JOIN public.llm_inferences i ON i.id=a.inference_id
         WHERE c.work_id=ANY($1) ORDER BY c.started_at,c.id",
    )
    .bind(&[root, first.0, second.0][..])
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        journal,
        [
            (root, "agent.planning".into(), high, true),
            (first.0, "agent.exec".into(), standard, true),
            (second.0, "agent.exec".into(), standard, true),
            (root, "agent.synthesis".into(), high, true),
        ]
    );
    let native_purposes: Vec<String> = sqlx::query_scalar(
        "SELECT request->>'purpose' FROM public.llm_inferences
         WHERE authority->>'source_kind'='work' AND authority->>'source_id'=$1 ORDER BY created_at,id",
    )
    .bind(root.to_string())
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(native_purposes, ["agent.planning", "agent.synthesis"]);
    let final_attempts = attempts(&pool, root).await;
    assert_eq!(
        final_attempts
            .iter()
            .map(|attempt| (
                attempt.number,
                attempt.phase.as_str(),
                attempt.status.as_str()
            ))
            .collect::<Vec<_>>(),
        [
            (1, "CREATE", "SUCCESS"),
            (2, "PLAN", "SUCCESS"),
            (3, "PLAN", "SUCCESS")
        ]
    );
    assert_eq!(final_attempts[0], *dispatch);
    assert_eq!(final_attempts[1].id, planning.id);
    assert_eq!(
        *provider.calls.lock().unwrap(),
        [
            Stage::Planning,
            Stage::First,
            Stage::Second,
            Stage::Synthesis
        ]
    );

    shutdown.cancel();
    work_worker.await.unwrap();
    inference_worker.await.unwrap();
    gateway.abort();
    server.abort();
    upstream.abort();
}

fn assert_dispatch(work: &Value) {
    let dispatch = &work["dispatch_result"];
    assert_eq!(dispatch["success"], true);
    assert_eq!(dispatch["decision"]["route"], "PLAN");
    assert_eq!(dispatch["decision"]["effort"], "high");
    assert_eq!(dispatch["decision"]["language"], "en");
    assert_eq!(dispatch["decision"]["organization"], "direct");
    assert_eq!(work["data"]["organization"], "direct");
    assert_eq!(dispatch["allowed_routes"], json!(["PLAN"]));
    assert_eq!(
        dispatch["pipeline_policy"]["dispatch_choices"],
        json!([{"route":"PLAN","effort":"high"}])
    );
    assert_eq!(dispatch["cost"].as_f64(), Some(0.0));
    assert!(dispatch["decision_inference"].is_null());
    assert_eq!(dispatch["contact_infos"], json!([]));
}

async fn attempts(pool: &PgPool, work: Uuid) -> Vec<Attempt> {
    sqlx::query_as(
        "SELECT id,lease_token,attempt_number AS number,phase,status FROM public.work_attempts
         WHERE work_id=$1 ORDER BY attempt_number",
    )
    .bind(work)
    .fetch_all(pool)
    .await
    .unwrap()
}

async fn json_response(request: reqwest::RequestBuilder, expected: StatusCode) -> Value {
    let response = request.send().await.unwrap();
    let status = response.status();
    let body = response.text().await.unwrap();
    assert_eq!(status, expected, "{body}");
    serde_json::from_str(&body).unwrap()
}

async fn set_high_model(pool: &PgPool, agent: i32, model: Option<i32>) {
    let result = sqlx::query(
        "UPDATE public.llm_profiles p SET text_high_llm_id=$2
         FROM public.agents a WHERE a.id=$1 AND a.profile_id=p.id",
    )
    .bind(agent)
    .bind(model)
    .execute(pool)
    .await
    .unwrap();
    assert_eq!(result.rows_affected(), 1);
}

async fn seed_models(pool: &PgPool, owner: i32, url: &str, key: &str) -> (i32, i32, i32) {
    let provider: i32 = sqlx::query_scalar(
        "INSERT INTO public.llm_providers(name,base_url,max_concurrent_calls,user_id)
         VALUES($1,$2,2,$3) RETURNING id",
    )
    .bind(format!("Synthetic explicit plan {key}"))
    .bind(url)
    .bind(owner)
    .fetch_one(pool)
    .await
    .unwrap();
    let models: Vec<(i32, String)> = sqlx::query_as(
        "INSERT INTO public.llms
            (llm_provider_id,code,llm_name,label,cost_per_input_token,cost_per_output_token)
         VALUES($1,$2,'explicit-plan-standard','Synthetic standard',1000,2000),
               ($1,$3,'explicit-plan-high','Synthetic high',1000,2000) RETURNING id,llm_name",
    )
    .bind(provider)
    .bind(format!("explicit-plan-standard-{key}"))
    .bind(format!("explicit-plan-high-{key}"))
    .fetch_all(pool)
    .await
    .unwrap();
    let id = |wanted: &str| models.iter().find(|(_, name)| name == wanted).unwrap().0;
    let standard = id("explicit-plan-standard");
    let high = id("explicit-plan-high");
    let profile: i32 = sqlx::query_scalar(
        "INSERT INTO public.llm_profiles
            (code,label,created_at,updated_at,text_standard_llm_id,text_high_llm_id)
         VALUES($1,'Synthetic explicit plan',now(),now(),$2,$3) RETURNING id",
    )
    .bind(format!("explicit-plan-profile-{key}"))
    .bind(standard)
    .bind(high)
    .fetch_one(pool)
    .await
    .unwrap();
    let title: i32 = sqlx::query_scalar(
        "INSERT INTO public.titles(label,gender) VALUES('Synthetic','F') RETURNING id",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    let agent: i32 = sqlx::query_scalar(
        "INSERT INTO public.agents(code,user_id,title_id,first_name,last_name,agent_driver,profile_id)
         VALUES($1,$2,$3,'Synthetic','Explicit planner','internal',$4) RETURNING id",
    )
    .bind(format!("explicit-plan-agent-{key}"))
    .bind(owner)
    .bind(title)
    .bind(profile)
    .fetch_one(pool)
    .await
    .unwrap();
    (agent, standard, high)
}

async fn model(
    State(provider): State<Arc<Provider>>,
    Json(request): Json<Value>,
) -> impl IntoResponse {
    let model = request["model"].as_str().unwrap();
    let messages = request["messages"].as_array().unwrap();
    let prompt =
        crate::app::inference::embedded_anthropic::fixture::prompt(&messages.last().unwrap()["content"]);
    let stage = match model {
        "explicit-plan-high" if request["tools"][0]["function"]["name"].is_string() => {
            Stage::Planning
        }
        "explicit-plan-high" => Stage::Synthesis,
        "explicit-plan-standard" if prompt.contains(FIRST_OBJECTIVE) => Stage::First,
        "explicit-plan-standard" if prompt.contains(SECOND_OBJECTIVE) => Stage::Second,
        _ => panic!("unexpected model in the explicit plan: {model}"),
    };
    provider.calls.lock().unwrap().push(stage);
    let (delta, reason, output_tokens) = match stage {
        Stage::Planning => {
            assert_eq!(request["tools"][0]["function"]["name"], "final_result");
            assert!(prompt.contains("Complete the synthetic explicit plan"));
            provider.planning_started.add_permits(1);
            provider.release_planning.acquire().await.unwrap().forget();
            let steps = [(FIRST_LABEL, FIRST_OBJECTIVE), (SECOND_LABEL, SECOND_OBJECTIVE)]
                .into_iter().map(|(label, objective)| json!({
                    "label":label,"objective":format!("<p>{objective}</p>"),"requirement_ids":["demand"],
                    "effort":"standard","tools":[],"steps":[],"item_count":1,
                    "item_work":"substantial","collection":null,
                })).collect::<Vec<_>>();
            let output = json!({"brief":{"objective":"<p>Complete the synthetic explicit plan.</p>"},"steps":steps});
            (
                json!({"role":"assistant","tool_calls":[{"index":0,"id":"explicit_plan_tool","type":"function",
                "function":{"name":"final_result","arguments":output.to_string()}}]}),
                "tool_calls",
                3,
            )
        }
        Stage::First => (
            json!({"role":"assistant","content":FIRST_RESULT}),
            "stop",
            3,
        ),
        Stage::Second => {
            assert!(request["messages"].to_string().contains(FIRST_RESULT));
            (
                json!({"role":"assistant","content":SECOND_RESULT}),
                "stop",
                5,
            )
        }
        Stage::Synthesis => {
            assert_eq!(request["temperature"], 0.2);
            assert!(prompt.find(FIRST_RESULT).unwrap() < prompt.find(SECOND_RESULT).unwrap());
            (
                json!({"role":"assistant","content":FINAL_RESULT}),
                "stop",
                2,
            )
        }
    };
    let first = json!({"id":"explicit_plan_fixture","object":"chat.completion.chunk","created":1,
        "model":model,"choices":[{"index":0,"delta":delta,"finish_reason":null}]});
    let end = json!({"id":"explicit_plan_fixture","object":"chat.completion.chunk","created":1,
        "model":model,"choices":[{"index":0,"delta":{},"finish_reason":reason}],
        "usage":{"prompt_tokens":7,"completion_tokens":output_tokens,"total_tokens":7+output_tokens}});
    (
        [(CONTENT_TYPE, "text/event-stream")],
        format!("data: {first}\n\ndata: {end}\n\ndata: [DONE]\n\n"),
    )
}
