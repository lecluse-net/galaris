use super::*;

const LOW_MODEL: &str = "fixture-chat-work-dispatcher";
const PLANNER_MODEL: &str = "fixture-chat-work-planner";
const HIGH_DEMAND: &str = "Write a detailed synthetic comparison of two fictional museum exhibits.";
const PLAN_DEMAND: &str =
    "Prepare two independent synthetic summaries, each with a separate result.";
const PLANNED_DEMAND: &str = "Coordinate the synthetic lighthouse facts into one reviewed summary.";
const LEAF_DEMAND: &str = "Write the synthetic lighthouse review in plain text.";
const LEAF_LABEL: &str = "Review the synthetic lighthouse facts";
const LEAF_RESULT: &str = "The synthetic lighthouse facts were reviewed in one text step.";
const SYNTHESIS: &str = "The coordinated synthetic lighthouse summary is ready.";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Phase {
    Prepare,
    Dispatch,
    Execute,
    Plan,
    Leaf,
    Synthesize,
}

struct DispatcherFixture {
    started: Semaphore,
    release: Semaphore,
    calls: Mutex<Vec<Phase>>,
}

#[derive(sqlx::FromRow)]
struct CompletedWork {
    work: Uuid,
    round: Uuid,
    ack: Uuid,
    notice: Uuid,
    agent_id: i32,
    requester: i32,
    forced_route: Option<String>,
    forced_effort: Option<String>,
    status: String,
    cost: f64,
    dispatch: Value,
    execution: Option<Value>,
    plan: Option<Value>,
    attempt_count: i32,
    notified_attempt: i32,
}

#[derive(Debug, sqlx::FromRow)]
struct Leaf {
    id: Uuid,
    status: String,
    cost: f64,
    result: String,
    independent_delivery: bool,
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_chat_http_plain_work_uses_the_durable_dispatcher() {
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
    let fixture = Arc::new(DispatcherFixture {
        started: Semaphore::new(0),
        release: Semaphore::new(0),
        calls: Mutex::new(Vec::new()),
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_url = format!("http://{}/v1", listener.local_addr().unwrap());
    let upstream = Router::new()
        .route("/v1/chat/completions", post(model))
        .with_state(fixture.clone());
    let upstream = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
    let source = Source::seed(&pool, &upstream_url).await;
    let low: i32 = sqlx::query_scalar(
        "INSERT INTO public.llms(llm_provider_id,code,llm_name,label,cost_per_input_token,cost_per_output_token)
         VALUES($1,$2,$3,'Synthetic Chat dispatcher',1000,2000) RETURNING id",
    ).bind(source.provider).bind(format!("chat-work-low-{}",source.room.simple())).bind(LOW_MODEL)
        .fetch_one(&pool).await.unwrap();
    let high: i32 = sqlx::query_scalar(
        "INSERT INTO public.llms(llm_provider_id,code,llm_name,label,cost_per_input_token,cost_per_output_token)
         VALUES($1,$2,$3,'Synthetic Chat planner',1000,2000) RETURNING id",
    ).bind(source.provider).bind(format!("chat-work-planner-{}",source.room.simple())).bind(PLANNER_MODEL)
        .fetch_one(&pool).await.unwrap();
    let added = sqlx::query(
        "UPDATE public.llm_profiles p SET text_low_llm_id=$2
         FROM public.agents a WHERE a.id=$1 AND a.profile_id=p.id AND p.text_high_llm_id IS NULL",
    )
    .bind(source.agent)
    .bind(low)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(added.rows_affected(), 1);

    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".to_owned());
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let key = params::auth_key(&pool, &encryption).await.unwrap();
    let sender = token(
        source.requester,
        source.role,
        "requester",
        source.room,
        &key,
    );
    let outsider = token(source.other, source.role, "other", source.room, &key);
    let shutdown = CancellationToken::new();
    let state = AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: Some(encryption.clone()),
        shutdown: shutdown.clone(),
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!(
        "http://{}/api/chat/rooms/{}/messages",
        listener.local_addr().unwrap(),
        source.room
    );
    let app = message_router::routes().with_state(state);
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let worker_handle = tokio::spawn(native_text::serve(
        pool.clone(),
        Some(encryption.clone()),
        shutdown.clone(),
    ));
    let inference = tokio::spawn(worker::serve(
        pool.clone(),
        Some(encryption),
        shutdown.clone(),
    ));
    let notifications = tokio::spawn(work_notifications::serve(pool.clone(), shutdown.clone()));
    let transport = provider_transport().unwrap();
    let client = transport.inner().unwrap();

    let mut previous = Vec::new();
    for (number, (demand, hidden, route, effort, planned)) in [
        (SOURCE_TEXT, false, "EXEC", "standard", false),
        (HIGH_DEMAND, true, "EXEC", "high", false),
        (PLAN_DEMAND, false, "PLAN", "high", false),
        (PLANNED_DEMAND, false, "PLAN", "high", true),
    ]
    .into_iter()
    .enumerate()
    {
        if planned {
            let added = sqlx::query(
                "UPDATE public.llm_profiles p SET text_high_llm_id=$2
                 FROM public.agents a WHERE a.id=$1 AND a.profile_id=p.id AND p.text_high_llm_id IS NULL",
            ).bind(source.agent).bind(high).execute(&pool).await.unwrap();
            assert_eq!(added.rows_affected(), 1);
        }
        let raw = if hidden {
            demand.to_owned()
        } else {
            format!("@work {demand}")
        };
        let request = json!({
            "client_message_id":Uuid::new_v4(),"text":raw,"text_format":"composer",
            "work_requested":hidden,"expected_deep":false,"language":"en",
        });
        assert_eq!(
            send(client, &endpoint, &outsider, &request).await.0,
            StatusCode::FORBIDDEN
        );
        let (status, receipt) = send(client, &endpoint, &sender, &request).await;
        assert_eq!(status, StatusCode::CREATED, "{receipt}");
        assert_eq!(receipt["text"], demand);
        let input: Uuid = serde_json::from_value(receipt["id"].clone()).unwrap();
        tokio::time::timeout(Duration::from_secs(20), fixture.started.acquire())
            .await
            .expect("the real Work dispatcher reached the provider")
            .unwrap()
            .forget();
        let (status, replay) = send(client, &endpoint, &sender, &request).await;
        assert_eq!(
            (status, &replay["id"]),
            (StatusCode::CREATED, &receipt["id"])
        );
        let mut changed = request.clone();
        changed["text"] = json!("@work Changed synthetic demand.");
        assert_eq!(
            send(client, &endpoint, &sender, &changed).await.0,
            StatusCode::CONFLICT
        );
        let waiting = messages(&pool, source.room).await;
        let [journal, ack] = &waiting[number * 3..] else {
            panic!("expected one queued Work and acknowledgement: {waiting:?}")
        };
        assert_eq!(journal.id, input);
        assert_eq!(journal.text, raw);
        assert!(ack.text.contains(PREPARED_LABEL));
        fixture.release.add_permits(1);

        let outcome = tokio::time::timeout(Duration::from_secs(25), async {
            loop {
                if let Some(settled) = completed(&pool, input).await {
                    break settled;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .expect("the Chat command published its terminal Work notification");
        assert_eq!(
            (outcome.agent_id, outcome.requester),
            (source.agent, source.requester)
        );
        assert_eq!(outcome.forced_route, None);
        assert_eq!(outcome.forced_effort, None);
        assert_eq!(outcome.attempt_count, outcome.notified_attempt);
        assert_eq!(outcome.dispatch["decision"]["route"], route);
        assert_eq!(outcome.dispatch["decision"]["effort"], effort);
        assert!(close_cost(
            outcome.dispatch["cost"].as_f64().unwrap(),
            0.013
        ));
        let dispatched: Uuid =
            serde_json::from_value(outcome.dispatch["decision_inference"]["inference_id"].clone())
                .unwrap();
        let traced: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT FROM public.llm_inferences i
             JOIN public.llm_inference_attempts a ON a.inference_id=i.id
             JOIN public.llm_calls c ON c.inference_attempt_id=a.id
             JOIN public.work_attempts t ON t.id=c.work_attempt_id
             WHERE i.id=$1 AND c.work_id=$2 AND c.purpose='agent.dispatch' AND c.llm_id=$3
               AND i.request#>>'{output,spec,contract}'='galaris.dispatcher.active/v5'
               AND t.phase='CREATE' AND t.attempt_number=1 AND a.result IS NOT NULL AND a.final_sequence IS NOT NULL)",
        ).bind(dispatched).bind(outcome.work).bind(low).fetch_one(&pool).await.unwrap();
        assert!(traced);
        let leaves: Vec<Leaf> = sqlx::query_as(
            "SELECT t.id,t.status::text,t.cost,t.execution_result->>'result' AS result,
                    t.messenger_connection_id IS NULL AND t.messenger_message_id IS NULL
                    AND t.message_platform IS NULL AND t.message_group_id IS NULL
                    AND NOT EXISTS (SELECT FROM public.conversation_work_links l WHERE l.work_id=t.id) AS independent_delivery
             FROM public.work t WHERE t.parent_id=$1 AND t.deleted_at IS NULL",
        ).bind(outcome.work).fetch_all(&pool).await.unwrap();
        let work_ids = std::iter::once(outcome.work)
            .chain(leaves.iter().map(|leaf| leaf.id))
            .collect::<Vec<_>>();
        let calls: Vec<(String, Option<Uuid>, i32, f64, bool)> = sqlx::query_as(
            "SELECT c.purpose,c.work_id,c.llm_id,c.cost,
                    c.status='completed' AND a.result IS NOT NULL AND a.final_sequence IS NOT NULL
             FROM public.llm_calls c JOIN public.llm_inference_attempts a ON a.id=c.inference_attempt_id
             WHERE c.conversation_round_id=$1 OR c.work_id=ANY($2) ORDER BY c.started_at,c.id",
        )
        .bind(outcome.round)
        .bind(&work_ids)
        .fetch_all(&pool)
        .await
        .unwrap();
        let rows = messages(&pool, source.room).await;
        let [journal, ack, notice] = &rows[number * 3..] else {
            panic!("expected one input and two outputs: {rows:?}")
        };
        assert_eq!(
            (journal.id, ack.id, notice.id),
            (input, outcome.ack, outcome.notice)
        );
        let mut expected = vec![
            ("conversation.work_objective", None, source.model, 0.013),
            ("agent.dispatch", Some(outcome.work), low, 0.013),
        ];
        if planned {
            let [leaf] = leaves.as_slice() else {
                panic!("expected one planned text leaf: {leaves:?}")
            };
            assert_eq!(leaf.status, "SUCCESS");
            assert_eq!(leaf.result, LEAF_RESULT);
            assert!(leaf.independent_delivery);
            assert!(close_cost(leaf.cost, 0.013));
            assert_eq!(outcome.status, "SUCCESS");
            assert_eq!(outcome.attempt_count, 3);
            assert!(close_cost(outcome.cost, 0.063));
            let plan = outcome.plan.unwrap();
            assert_eq!(plan["cursor"], 1);
            assert!(close_cost(
                plan["accounted_child_cost"].as_f64().unwrap(),
                0.013
            ));
            let result = outcome.execution.unwrap();
            assert_eq!(result["result"], SYNTHESIS);
            assert_eq!(result["metadata"]["child_work_ids"], json!([leaf.id]));
            assert!(close_cost(result["cost"].as_f64().unwrap(), 0.024));
            assert_eq!(notice.text, SYNTHESIS);
            expected.extend([
                ("agent.planning", Some(outcome.work), high, 0.013),
                ("agent.exec", Some(leaf.id), source.model, 0.013),
                ("agent.synthesis", Some(outcome.work), high, 0.011),
            ]);
        } else if route == "EXEC" {
            assert!(leaves.is_empty());
            assert_eq!(outcome.status, "SUCCESS");
            assert!(close_cost(outcome.cost, 0.039));
            let result = outcome.execution.unwrap();
            assert_eq!(result["result"], ANSWER);
            assert_eq!(notice.text, ANSWER);
            expected.push(("agent.exec", Some(outcome.work), source.model, 0.013));
            let identity: Value = sqlx::query_scalar(
                "SELECT data->'agent_run' FROM public.work_attempts WHERE work_id=$1 AND attempt_number=2",
            ).bind(outcome.work).fetch_one(&pool).await.unwrap();
            assert_eq!(identity["effort"], effort);
            assert_eq!(identity["executor_profile_effort"], "standard");
        } else {
            assert!(leaves.is_empty());
            assert_eq!(outcome.status, "ERROR");
            assert!(close_cost(outcome.cost, 0.026));
            assert!(notice.text.contains("could not complete it"));
        }
        assert_eq!(calls.len(), expected.len(), "{calls:?}");
        for (
            (purpose, work, model, cost, completed),
            (expected_purpose, expected_work, expected_model, expected_cost),
        ) in calls.iter().zip(&expected)
        {
            assert_eq!(
                (purpose.as_str(), work, model),
                (*expected_purpose, expected_work, expected_model)
            );
            assert!(close_cost(*cost, *expected_cost));
            assert!(*completed);
        }
        let reservations: Vec<String> = sqlx::query_scalar(
            "SELECT request->>'purpose' FROM public.llm_inferences
             WHERE request#>>'{origin,round_id}'=$1 OR request#>>'{origin,work_id}'=ANY($2) ORDER BY created_at,id",
        ).bind(outcome.round.to_string()).bind(work_ids.iter().map(Uuid::to_string).collect::<Vec<_>>()).fetch_all(&pool).await.unwrap();
        assert_eq!(
            reservations,
            expected
                .iter()
                .map(|(purpose, _, _, _)| *purpose)
                .collect::<Vec<_>>()
        );
        let (status, replay) = send(client, &endpoint, &sender, &request).await;
        assert_eq!(
            (status, &replay["id"]),
            (StatusCode::CREATED, &receipt["id"])
        );
        assert_eq!(messages(&pool, source.room).await.len(), (number + 1) * 3);
        assert!(!previous.contains(&outcome.work));
        previous.push(outcome.work);
    }
    assert_eq!(
        *fixture.calls.lock().unwrap(),
        [
            Phase::Prepare,
            Phase::Dispatch,
            Phase::Execute,
            Phase::Prepare,
            Phase::Dispatch,
            Phase::Execute,
            Phase::Prepare,
            Phase::Dispatch,
            Phase::Prepare,
            Phase::Dispatch,
            Phase::Plan,
            Phase::Leaf,
            Phase::Synthesize
        ]
    );
    shutdown.cancel();
    notifications.await.unwrap();
    inference.await.unwrap();
    worker_handle.await.unwrap();
    server.abort();
    upstream.abort();
}

async fn completed(pool: &PgPool, input: Uuid) -> Option<CompletedWork> {
    sqlx::query_as(
        "SELECT t.id AS work,l.round_id AS round,o.message_id AS ack,l.notification_message_id AS notice,
                t.agent_id,t.requester_user_id AS requester,t.forced_route,t.forced_effort,t.status::text,
                t.cost,t.dispatch_result AS dispatch,t.execution_result AS execution,t.plan,t.attempt_count,
                l.notification_work_attempt_count AS notified_attempt
         FROM public.work t JOIN public.conversation_work_links l ON l.work_id=t.id
         JOIN public.conversation_round_messages o ON o.round_id=l.round_id AND o.role='output' AND o.sequence=1
         WHERE t.messenger_message_id=$1 AND t.status IN ('SUCCESS','ERROR') AND t.lease_token IS NULL
           AND l.notification_state='DELIVERED' AND l.notification_message_id IS NOT NULL",
    ).bind(input).fetch_optional(pool).await.unwrap()
}

async fn model(
    State(fixture): State<Arc<DispatcherFixture>>,
    Json(request): Json<Value>,
) -> impl IntoResponse {
    let model = request["model"].as_str().unwrap();
    let prompt = request["messages"].as_array().unwrap().last().unwrap()["content"]
        .as_str()
        .unwrap();
    let tool = &request["tools"][0]["function"];
    let (phase, fields) = if model == LOW_MODEL {
        assert_eq!(tool["name"], "final_result");
        assert!(
            tool["parameters"]["required"]
                .as_array()
                .unwrap()
                .contains(&json!("route"))
        );
        let (route, effort) = if prompt.contains(PLAN_DEMAND) || prompt.contains(PLANNED_DEMAND) {
            ("PLAN", "high")
        } else if prompt.contains(HIGH_DEMAND) {
            ("EXEC", "high")
        } else {
            assert!(prompt.contains(SOURCE_TEXT), "{prompt}");
            ("EXEC", "standard")
        };
        (
            Phase::Dispatch,
            Some(json!({"route":route,"effort":effort,"organization":"direct","language":"en"})),
        )
    } else if model == PLANNER_MODEL && tool["name"] == "final_result" {
        assert!(prompt.contains(PLANNED_DEMAND), "{prompt}");
        let plan = json!({
            "brief":{"objective":format!("<p>{PLANNED_DEMAND}</p>")},
            "steps":[{"label":LEAF_LABEL,"objective":format!("<p>{LEAF_DEMAND}</p>"),
                      "requirement_ids":["demand"],"effort":"standard","tools":[],"steps":[],
                      "item_count":1,"item_work":"substantial","collection":null}],
        });
        (Phase::Plan, Some(plan))
    } else if model == PLANNER_MODEL {
        assert_eq!(request["temperature"], 0.2);
        assert!(request["tools"].is_null() || request["tools"] == json!([]));
        assert!(
            prompt.contains(LEAF_LABEL) && prompt.contains(LEAF_RESULT),
            "{prompt}"
        );
        (Phase::Synthesize, None)
    } else if tool["name"] == "final_result" {
        assert_eq!(model, MODEL);
        (
            Phase::Prepare,
            Some(
                json!({"label":PREPARED_LABEL,"objective":format!("<p>{PREPARED_CONTEXT}</p>"),"write_targets":[]}),
            ),
        )
    } else {
        assert_eq!(model, MODEL);
        assert!(request["tools"].is_null() || request["tools"] == json!([]));
        if prompt.contains(LEAF_DEMAND) {
            (Phase::Leaf, None)
        } else {
            assert!(prompt.contains(PREPARED_CONTEXT), "{prompt}");
            (Phase::Execute, None)
        }
    };
    fixture.calls.lock().unwrap().push(phase);
    if phase == Phase::Dispatch {
        fixture.started.add_permits(1);
        fixture.release.acquire().await.unwrap().forget();
    }
    let (delta, reason) = if let Some(fields) = fields {
        (
            json!({"role":"assistant","tool_calls":[{"index":0,"id":"plain_work_fixture","type":"function",
                   "function":{"name":"final_result","arguments":fields.to_string()}}]}),
            "tool_calls",
        )
    } else {
        let text = match phase {
            Phase::Leaf => LEAF_RESULT,
            Phase::Synthesize => SYNTHESIS,
            _ => ANSWER,
        };
        (json!({"role":"assistant","content":text}), "stop")
    };
    let chunk = json!({"id":"plain_chat_work_fixture","object":"chat.completion.chunk","created":1,
        "model":model,"choices":[{"index":0,"delta":delta,"finish_reason":null}]});
    let output_tokens = if phase == Phase::Synthesize { 2 } else { 3 };
    let end = json!({"id":"plain_chat_work_fixture","object":"chat.completion.chunk","created":1,
        "model":model,"choices":[{"index":0,"delta":{},"finish_reason":reason}],
        "usage":{"prompt_tokens":7,"completion_tokens":output_tokens,"total_tokens":7+output_tokens}});
    (
        [(CONTENT_TYPE, "text/event-stream")],
        format!("data: {chunk}\n\ndata: {end}\n\ndata: [DONE]\n\n"),
    )
}
