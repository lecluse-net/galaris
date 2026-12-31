use super::*;

#[path = "plain/clarification.rs"]
mod clarification;
#[path = "plain/codex.rs"]
mod codex;
#[path = "plain/delegation.rs"]
mod delegation;
#[path = "plain/executor.rs"]
mod executor;
#[path = "plain/retry.rs"]
mod retry;

const LOW_MODEL: &str = "fixture-chat-work-dispatcher";
const PLANNER_MODEL: &str = "fixture-chat-work-planner";
const HIGH_DEMAND: &str = "Write a detailed synthetic comparison of two fictional museum exhibits for curator@example.org.";
const PLAN_DEMAND: &str =
    "Prepare two independent synthetic summaries, each with a separate result.";
const PLANNED_DEMAND: &str = "Coordinate the synthetic lighthouse facts into one reviewed summary.";
const LEAF_DEMAND: &str = "Write the synthetic lighthouse review in plain text.";
const LEAF_LABEL: &str = "Review the synthetic lighthouse facts";
const LEAF_RESULT: &str = "The synthetic lighthouse facts were reviewed in one text step.";
const SYNTHESIS: &str = "The coordinated synthetic lighthouse summary is ready.";
const SUBMIT_DEMAND: &str = "Start a background Work to describe the synthetic shell.";
const EXTRA: &str = "Include the synthetic specimen number.";
const HELD_DEMAND: &str = "Revise the paused work item ";
const HELD_EXTRA: &str = "Add the specimen weight in grams.";
const REPLACE_DEMAND: &str = "Replace the latest synthetic shell Work with a second survey.";
const REPLAY_DEMAND: &str = "Repeat the prior replacement for ";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Phase {
    Chat,
    Submit,
    Inspect,
    Amend,
    InspectLatest,
    Replace,
    Delegate,
    Directory,
    Peer,
    Confirm,
    Prepare,
    Dispatch,
    Execute,
    Plan,
    Leaf,
    Synthesize,
}

struct DispatcherFixture {
    retry: bool,
    interrupt: bool,
    held: bool,
    high_quota: bool,
    truncated_decision: bool,
    missing_answer: bool,
    peer: Mutex<Option<(i32, Uuid, bool)>>,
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
    serve_journey(Journey::Direct).await
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_chat_http_plain_work_run_queues_and_amends_once() {
    serve_journey(Journey::Submit).await
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_chat_http_plain_work_run_amends_held_submission() {
    serve_journey(Journey::Held { late_topic: false }).await
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_chat_http_plain_work_run_keeps_admission_after_live_classification() {
    serve_journey(Journey::Held { late_topic: true }).await
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_chat_http_plain_work_run_replaces_before_dispatch() {
    serve_journey(Journey::QueuedReplacement).await
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_chat_http_plain_work_run_blocks_changed_predecessor() {
    serve_journey(Journey::ChangedPredecessor).await
}

enum Journey {
    Retry,
    Codex(codex::Scenario),
    Direct,
    Submit,
    Held { late_topic: bool },
    QueuedReplacement,
    ChangedPredecessor,
    Delegation,
    RevokedPeer,
    RevokedSummary,
    PeerMessage { revoke: bool },
}

async fn serve_journey(journey: Journey) {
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
    let inherited = matches!(journey, Journey::Codex(scenario) if scenario.work_quota());
    let exercise = crate::app::llm::fixture_catalog::with_catalog_slot(
        &pool,
        "anthropic-api",
        Box::pin(exercise_journey(pool.clone(), journey)),
    );
    if inherited {
        codex::with_global_profiles(&pool, exercise).await;
    } else {
        exercise.await;
    }
}

async fn exercise_journey(pool: PgPool, journey: Journey) {
    let fixture = Arc::new(DispatcherFixture {
        retry: matches!(journey, Journey::Retry),
        interrupt: matches!(journey, Journey::Codex(codex::Scenario::Interrupted)),
        held: matches!(journey, Journey::Held { .. }),
        high_quota: matches!(journey, Journey::Codex(codex::Scenario::HighQuota)),
        missing_answer: matches!(
            journey,
            Journey::Codex(codex::Scenario::TruncatedDecision { missing: true, .. })
        ),
        truncated_decision: matches!(
            journey,
            Journey::Codex(codex::Scenario::TruncatedDecision { .. })
        ),
        peer: Mutex::new(None),
        started: Semaphore::new(0),
        release: Semaphore::new(0),
        calls: Mutex::new(Vec::new()),
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_url = format!("http://{}/v1", listener.local_addr().unwrap());
    let upstream = Router::new()
        .route("/v1/chat/completions", post(model))
        .route("/backend-api/codex/responses", post(codex::reply))
        .route("/v1/systemone", post(codex::decide))
        .route("/v1/messages", post(executor::reply))
        .route("/v1/messages/count_tokens", post(|| async { Json(json!({"input_tokens":7})) }))
        .with_state(fixture.clone());
    let upstream = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
    let source = Source::seed(&pool, &upstream_url).await;
    if matches!(journey, Journey::Held { .. }) {
        super::seed_chat_contact(&pool, &source).await;
    }
    if matches!(journey, Journey::Held { late_topic: false } | Journey::QueuedReplacement) {
        sqlx::query("WITH topic AS (INSERT INTO topics(id,title) VALUES($1,'Synthetic shell survey') RETURNING id)
            UPDATE messenger_rooms SET topic_id=topic.id FROM topic WHERE messenger_rooms.id=$2")
            .bind(Uuid::new_v4()).bind(source.room).execute(&pool).await.unwrap();
    }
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
    crate::app::inference::embedded_anthropic::fixture::configure(
        &pool, source.model, Some(high), &upstream_url, &encryption,
    ).await;
    if fixture.retry {
        sqlx::query("UPDATE llm_profiles SET text_high_llm_id=$2 WHERE id=(SELECT profile_id FROM agents WHERE id=$1)")
            .bind(source.agent).bind(high).execute(&pool).await.unwrap();
    }
    let _codex = if let Journey::Codex(scenario) = journey {
        Some(codex::configure(&pool, &source, low, &upstream_url, &encryption, scenario).await)
    } else {
        None
    };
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
    let listener = tokio::net::TcpListener::bind("127.0.0.1:8000").await.unwrap();
    let endpoint = format!(
        "http://{}/api/chat/rooms/{}/messages",
        listener.local_addr().unwrap(),
        source.room
    );
    let app = message_router::routes()
        .merge(crate::app::chat::activity_router::routes())
        .merge(crate::app::inference::call_router::routes())
        .merge(crate::app::conversation::rounds::routes())
        .merge(crate::app::orchestration::work::native_router::routes())
        .merge(retry::gateway(&fixture))
        .with_state(state);
    let server = tokio::spawn(async move {
        axum::serve(listener, app.into_make_service_with_connect_info::<std::net::SocketAddr>())
            .await.unwrap()
    });
    let (release, historical) = tokio::sync::oneshot::channel::<Uuid>();
    let release = fixture.interrupt.then_some(release);
    let worker_handle = tokio::spawn({
        let (pool, key, stop) = (pool.clone(), encryption.clone(), shutdown.clone());
        async move {
            if let Ok(work) = historical.await {
                native_text::historical::install(&pool, work, Some(&key)).await;
            }
            native_text::serve(pool, Some(key), stop).await;
        }
    });
    let inference = tokio::spawn(worker::serve(
        pool.clone(),
        Some(encryption),
        shutdown.clone(),
    ));
    let notifications = tokio::spawn(work_notifications::serve(pool.clone(), shutdown.clone()));
    let transport = provider_transport().unwrap();
    let client = transport.inner().unwrap();
    if !matches!(journey, Journey::Direct) {
        submit_work(pool, source, client, endpoint, sender, fixture, journey, release).await;
    } else {
        direct_work(
            pool, source, client, endpoint, sender, outsider, fixture, low, high, &key,
        )
        .await;
    }
    shutdown.cancel();
    notifications.await.unwrap();
    inference.await.unwrap();
    worker_handle.await.unwrap();
    server.abort();
    upstream.abort();
}

async fn direct_work(
    pool: PgPool,
    source: Source,
    client: &reqwest::Client,
    endpoint: String,
    sender: String,
    outsider: String,
    fixture: Arc<DispatcherFixture>,
    low: i32,
    high: i32,
    key: &str,
) {
    // The local composer only speaks for an authenticated human. A peer
    // cannot use that transport to turn a directive into a background Work.
    let identity = "UPDATE public.messenger_users u SET is_ai=$3
        FROM public.messenger_room_users m
        WHERE m.room_id=$1 AND m.user_id=u.id AND u.galaris_user_id=$2";
    let changed = sqlx::query(identity)
        .bind(source.room)
        .bind(source.requester)
        .bind(true)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(changed.rows_affected(), 1);
    let unauthorized = json!({"client_message_id":Uuid::new_v4(),"text":"@plan Attempt a peer instruction.",
        "text_format":"composer","expected_deep":false,"language":"en"});
    let (status, _) = send(client, &endpoint, &sender, &unauthorized).await;
    sqlx::query(identity)
        .bind(source.room)
        .bind(source.requester)
        .bind(false)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(fixture.calls.lock().unwrap().is_empty());
    assert!(
        !sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT FROM public.work WHERE agent_id=$1)")
            .bind(source.agent)
            .fetch_one(&pool)
            .await
            .unwrap()
    );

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
        let mut request = json!({
            "client_message_id":Uuid::new_v4(),"text":raw,"text_format":"composer",
            "work_requested":hidden,"expected_deep":false,"language":"en",
        });
        if hidden {
            let topic: Uuid = sqlx::query_scalar(
                "INSERT INTO topics(id,title) VALUES(gen_random_uuid(),'Explicit museum topic') RETURNING id",
            )
            .fetch_one(&pool).await.unwrap();
            request["topic_id"] = json!(topic);
            assert_eq!(send(client, &endpoint, &sender, &request).await.0, StatusCode::FORBIDDEN);
            sqlx::query("INSERT INTO role_privileges(role_id,privilege_id)
                         SELECT $1,id FROM privileges WHERE code='TOPIC_EDIT'")
                .bind(source.role).execute(&pool).await.unwrap();
        }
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
        let classified = if planned {
            Some(classify_input(&pool, &source, input).await)
        } else {
            None
        };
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
        if hidden {
            let topic: Option<Uuid> = sqlx::query_scalar("SELECT topic_id FROM work WHERE id=$1")
                .bind(outcome.work).fetch_one(&pool).await.unwrap();
            assert_eq!(json!(topic), request["topic_id"]);
        }
        assert_eq!(
            (outcome.agent_id, outcome.requester),
            (source.agent, source.requester)
        );
        assert_eq!(outcome.forced_route, None);
        assert_eq!(outcome.forced_effort, None);
        assert_eq!(outcome.attempt_count, outcome.notified_attempt);
        assert_eq!(outcome.dispatch["decision"]["route"], route);
        assert_eq!(outcome.dispatch["decision"]["effort"], effort);
        let contacts = &outcome.dispatch["contact_infos"];
        if demand == HIGH_DEMAND {
            assert_eq!(contacts[0]["value"], "curator@example.org");
            let queued: Vec<Value> = sqlx::query_scalar(
                "SELECT coordinate FROM public.contact_discovery_jobs
                 WHERE agent_id=$1 AND source_kind='work' AND source_ref=$2",
            )
            .bind(source.agent)
            .bind(outcome.work.to_string())
            .fetch_all(&pool)
            .await
            .unwrap();
            assert_eq!(queued, [contacts[0].clone()]);
        } else {
            assert_eq!(contacts, &json!([]));
        }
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
               AND i.request ? 'run_file'
               AND t.phase='CREATE' AND t.attempt_number=1 AND a.result IS NOT NULL AND a.final_sequence IS NOT NULL)",
        ).bind(dispatched).bind(outcome.work).bind(low).fetch_one(&pool).await.unwrap();
        assert!(traced);
        let frozen = crate::app::inference::store::InferenceStore::new(pool.clone())
            .read(dispatched)
            .await
            .unwrap();
        assert_eq!(
            frozen.request["output"]["spec"]["contract"],
            "galaris.dispatcher.active/v5"
        );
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
             FROM public.llm_calls c
             LEFT JOIN public.llm_call_events e ON c.inference_attempt_id IS NULL AND e.call_id=c.id AND e.sequence=1
             LEFT JOIN public.llm_inference_attempts a ON a.id=coalesce(c.inference_attempt_id,
                 CASE WHEN c.purpose='agent.exec' THEN (e.payload#>>'{producer,parent,attempt_id}')::uuid END)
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
            let topics: Vec<Option<Uuid>> = sqlx::query_scalar(
                "SELECT topic_id FROM work WHERE id=ANY($1)",
            )
            .bind(&work_ids)
            .fetch_all(&pool)
            .await
            .unwrap();
            assert_eq!(topics, [classified; 2]);
            assert!(close_cost(leaf.cost, 0.013));
            assert_eq!(outcome.status, "SUCCESS");
            assert_eq!(outcome.attempt_count, 3);
            assert!(close_cost(outcome.cost, 0.063));
            let plan = outcome.plan.unwrap();
            assert_eq!(plan["steps"][0]["organization"], "tracked");
            assert_eq!(plan["steps"][0]["effort"], "high");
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
                ("agent.exec", Some(leaf.id), high, 0.013),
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
    // Both models are valid, but the high-effort target was replaced while
    // the provider was deciding. Neither target can consume that answer.
    let before = fixture.calls.lock().unwrap().len();
    let request = json!({"client_message_id":Uuid::new_v4(),"text":format!("@work {HIGH_DEMAND}"),
        "text_format":"composer","expected_deep":false,"language":"en"});
    let (status, receipt) = send(client, &endpoint, &sender, &request).await;
    assert_eq!(status, StatusCode::CREATED, "{receipt}");
    let input = serde_json::from_value(receipt["id"].clone()).unwrap();
    tokio::time::timeout(Duration::from_secs(20), fixture.started.acquire())
        .await
        .unwrap()
        .unwrap()
        .forget();
    let replace = "UPDATE public.llm_profiles p SET text_high_llm_id=$2 FROM public.agents a WHERE a.id=$1 AND a.profile_id=p.id";
    sqlx::query(replace)
        .bind(source.agent)
        .bind(source.model)
        .execute(&pool)
        .await
        .unwrap();
    fixture.release.add_permits(1);
    let result = tokio::time::timeout(Duration::from_secs(22), async {
        loop {
            if let Some(result) = completed(&pool, input).await {
                break result;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("changed profile should close the dispatch");
    sqlx::query(replace)
        .bind(source.agent)
        .bind(high)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        &fixture.calls.lock().unwrap()[before..],
        &[Phase::Prepare, Phase::Dispatch]
    );
    assert_eq!(result.status, "ERROR");
    assert_eq!(result.attempt_count, 1);
    assert!(close_cost(result.cost, 0.026));
    clarification::exercise(
        &pool, &source, client, &endpoint, &sender, &outsider, &fixture, key,
    )
    .await;
    sqlx::query("UPDATE public.llm_profiles p SET text_low_llm_id=NULL FROM public.agents a WHERE a.id=$1 AND a.profile_id=p.id")
        .bind(source.agent).execute(&pool).await.unwrap();
    for (directive, route, effort) in [
        ("@work", None, None),
        ("@work @standard", None, Some("standard")),
        ("@exec", Some("EXEC"), None),
    ] {
        let before = fixture.calls.lock().unwrap().len();
        let request = json!({"client_message_id":Uuid::new_v4(),"text":format!("{directive} Describe a fictional shell for reader@example.org."),
        "text_format":"composer","expected_deep":false,"language":"en"});
        let (status, receipt) = send(client, &endpoint, &sender, &request).await;
        assert_eq!(status, StatusCode::CREATED, "{receipt}");
        let input = serde_json::from_value(receipt["id"].clone()).unwrap();
        let result = tokio::time::timeout(Duration::from_secs(22), async {
            loop {
                if let Some(result) = completed(&pool, input).await {
                    break result;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .expect("text answer without a configured dispatcher");
        if let Some(route) = route {
            assert_human_route(&pool, input, route).await;
        }
        assert_eq!(
            &fixture.calls.lock().unwrap()[before..],
            &[Phase::Prepare, Phase::Execute]
        );
        assert_eq!(result.status, "SUCCESS");
        assert_eq!(
            (
                result.forced_route.as_deref(),
                result.forced_effort.as_deref()
            ),
            (route, effort)
        );
        assert_eq!(result.dispatch["decision_inference"], Value::Null);
        assert_eq!(
            result.dispatch["contact_infos"][0]["value"],
            "reader@example.org"
        );
        assert_eq!(result.dispatch["decision"]["effort"], "standard");
        assert_eq!(result.execution.unwrap()["result"], ANSWER);
        assert!(close_cost(result.cost, 0.026));
    }
    // A forced PLAN has its own durable CREATE receipt. It only needs the
    // planner profile, even when dispatch inference is not configured.
    let before = fixture.calls.lock().unwrap().len();
    let request = json!({"client_message_id":Uuid::new_v4(),"text":format!("@plan {PLANNED_DEMAND}"),
        "text_format":"composer","expected_deep":false,"language":"en"});
    let (status, receipt) = send(client, &endpoint, &sender, &request).await;
    assert_eq!(status, StatusCode::CREATED, "{receipt}");
    let input = serde_json::from_value(receipt["id"].clone()).unwrap();
    let result = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            if let Some(result) = completed(&pool, input).await {
                break result;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("forced plan completed and notified");
    assert_human_route(&pool, input, "PLAN").await;
    assert_eq!(
        &fixture.calls.lock().unwrap()[before..],
        &[Phase::Prepare, Phase::Plan, Phase::Leaf, Phase::Synthesize]
    );
    assert_eq!(result.status, "SUCCESS");
    assert_eq!(result.forced_route.as_deref(), Some("PLAN"));
    assert_eq!(result.forced_effort.as_deref(), Some("high"));
    assert_eq!(result.dispatch["decision_inference"], Value::Null);
    assert_eq!(result.dispatch["decision"]["effort"], "high");
    assert_eq!(result.execution.unwrap()["result"], SYNTHESIS);
    assert!(close_cost(result.cost, 0.050));
}

async fn assert_human_route(pool: &PgPool, input: Uuid, future: &str) {
    let trace: Value = sqlx::query_scalar(
        "SELECT r.execution_result#>'{metadata,dispatch_result}' FROM public.conversation_rounds r
         JOIN public.conversation_round_messages i ON i.round_id=r.id AND i.role='input'
         WHERE i.message_id=$1 AND r.status='SUCCEEDED'",
    )
    .bind(input)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(trace["decision"]["route"], "EXEC");
    assert_eq!(trace["decision"]["effort"], "standard");
    assert_eq!(trace["pipeline_policy"]["use_planner"], false);
    assert_eq!(trace["decision_inference"], Value::Null);
    assert_eq!(trace["conversation_route_directive"], future);
}

async fn submit_work(
    pool: PgPool,
    source: Source,
    client: &reqwest::Client,
    endpoint: String,
    sender: String,
    fixture: Arc<DispatcherFixture>,
    journey: Journey,
    historical: Option<tokio::sync::oneshot::Sender<Uuid>>,
) {
    let queued = matches!(
        journey,
        Journey::QueuedReplacement | Journey::ChangedPredecessor | Journey::Held { .. } | Journey::Codex(_)
    );
    // A genuine Chat turn, without @work, publishes a single Work even if
    // the provider repeats the same tool action with a new call ID.
    sqlx::query("UPDATE public.agents SET user_id=$2 WHERE id=$1")
        .bind(source.agent)
        .bind(source.requester)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO services(code,label,description,connection_schema) VALUES('work','Work','','{}') ON CONFLICT(code) DO NOTHING")
        .execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO connections(service_id,agent_id,active) SELECT id,$1,true FROM services WHERE code='work'")
        .bind(source.agent).execute(&pool).await.unwrap();
    if matches!(journey, Journey::Codex(_)) {
        sqlx::query(
            "INSERT INTO connection_function_state(connection_id,function_name,enabled,state)
             SELECT c.id,'work_pause',false,'disabled' FROM connections c
             JOIN services s ON s.id=c.service_id WHERE c.agent_id=$1 AND s.code='work'",
        )
        .bind(source.agent)
        .execute(&pool)
        .await
        .unwrap();
    }
    if matches!(
        journey,
        Journey::Delegation
            | Journey::RevokedPeer
            | Journey::RevokedSummary
            | Journey::PeerMessage { .. }
    ) {
        return delegation::exercise(
            &pool, &source, client, &endpoint, &sender, &fixture, journey,
        )
        .await;
    }
    if matches!(journey, Journey::Codex(codex::Scenario::Greeting)) {
        return codex::ordinary_chat(&pool, client, &endpoint, &sender, &fixture).await;
    }
    if let Journey::Codex(scenario) = journey && scenario.directive() {
        let request = json!({"client_message_id":Uuid::new_v4(),"text":format!("@exec {SUBMIT_DEMAND}"),
            "text_format":"composer","expected_deep":false,"language":"en"});
        let (status, receipt) = send(client, &endpoint, &sender, &request).await;
        assert_eq!(status, StatusCode::CREATED, "{receipt}");
        let input = serde_json::from_value(receipt["id"].clone()).unwrap();
        return codex::verify(&pool, input, &fixture, source.requester, scenario).await;
    }
    let before = fixture.calls.lock().unwrap().len();
    let mut slot = pool.begin().await.unwrap();
    if queued {
        native_text::occupy_agent_slot(&mut slot, source.agent).await;
    }
    let inspect_chat = matches!(journey, Journey::Codex(codex::Scenario::Execute));
    if inspect_chat || fixture.high_quota {
        sqlx::query("INSERT INTO role_privileges(role_id,privilege_id)
                     SELECT $1,id FROM privileges WHERE code IN ('CHAT_ACCESS','CONVERSATION_ACCESS','LLM_CALL_ACCESS','WORK_ACCESS')
                     ON CONFLICT DO NOTHING")
            .bind(source.role).execute(&pool).await.unwrap();
    }
    if !inspect_chat && !fixture.high_quota && !fixture.truncated_decision {
        fixture.release.add_permits(1);
    }
    let request = json!({"client_message_id":Uuid::new_v4(),"text":SUBMIT_DEMAND,"text_format":"composer","expected_deep":false,"language":"en"});
    let (status, receipt) = send(client, &endpoint, &sender, &request).await;
    assert_eq!(status, StatusCode::CREATED, "{receipt}");
    let input = serde_json::from_value(receipt["id"].clone()).unwrap();
    if fixture.retry {
        return retry::exercise(&pool, &source, client, &endpoint, &sender, &fixture, input).await;
    }
    if let Journey::Codex(scenario) = journey {
        if inspect_chat {
            tokio::time::timeout(Duration::from_secs(20), fixture.started.acquire())
                .await.unwrap().unwrap().forget();
            check_work_run_trace(client, &endpoint, &sender, input, false).await;
            fixture.release.add_permits(1);
        }
        let work = if scenario.executes() {
            let id = acknowledged(&pool, input).await;
            if inspect_chat {
                check_work_run_trace(client, &endpoint, &sender, input, true).await;
            }
            slot.rollback().await.unwrap();
            if let Some(release) = historical {
                release.send(id).unwrap();
            }
            Some(id)
        } else {
            None
        };
        if let codex::Scenario::TruncatedDecision { revoke, .. } = scenario {
            tokio::time::timeout(Duration::from_secs(20), fixture.started.acquire())
                .await
                .expect("Work reached the decision provider")
                .unwrap()
                .forget();
            if revoke {
                let revoked = sqlx::query(
                    "UPDATE llm_providers SET is_active=false
                     WHERE user_id=$1 AND catalog_code='openai-chatgpt' AND is_active",
                )
                .bind(source.requester)
                .execute(&pool)
                .await
                .unwrap();
                assert_eq!(revoked.rows_affected(), 1);
            }
            fixture.release.add_permits(1);
        }
        if fixture.high_quota {
            tokio::time::timeout(Duration::from_secs(20), fixture.started.acquire())
                .await.expect("Work model should receive the tool receipt").unwrap().forget();
            check_work_calls(client, &endpoint, &sender, work.unwrap(), false).await;
            let base = endpoint.split_once("/api/chat/").unwrap().0;
            let response = client.post(format!("{base}/api/work/activity")).bearer_auth(&sender)
                .json(&json!({"work_ids":[work.unwrap()]})).send().await.unwrap()
                .error_for_status().unwrap().json::<Vec<Value>>().await.unwrap();
            fixture.release.add_permits(1);
            let live = &response[0]["live"]["result"];
            assert_eq!(live["messages"][0]["tool_name"], "team_list", "running Work step");
            assert!(live["messages"][0]["tool_arguments"].is_null());
            assert!(live["messages"][0]["tool_result"].is_null());
        }
        if fixture.interrupt {
            return codex::retry_interrupted(&pool, &source, client, &endpoint, &sender, &fixture, work.unwrap()).await;
        }
        codex::verify(&pool, input, &fixture, source.requester, scenario).await;
        if fixture.high_quota {
            check_work_calls(client, &endpoint, &sender, work.unwrap(), true).await;
        }
        if inspect_chat {
            check_receipt_visibility(&pool, client, &endpoint, &sender, input, source.agent).await;
        }
        return;
    }
    let original = if queued {
        acknowledged(&pool, input).await
    } else {
        let result = tokio::time::timeout(Duration::from_secs(22), async {
            loop {
                if let Some(result) = completed(&pool, input).await {
                    break result;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .unwrap_or_else(|_| {
            panic!(
                "missing Chat Work receipt, phases {:?}",
                &fixture.calls.lock().unwrap()[before..]
            )
        });
        assert_eq!(result.status, "SUCCESS");
        assert_eq!(result.forced_route.as_deref(), Some("EXEC"));
        assert_eq!(result.forced_effort, None);
        executor::verify_notice(&pool, &result).await;
        assert_eq!(result.execution.unwrap()["result"], ANSWER);
        assert!(close_cost(result.cost, 0.026));
        assert_eq!(
            &fixture.calls.lock().unwrap()[before..],
            &[
                Phase::Submit,
                Phase::Submit,
                Phase::Inspect,
                Phase::Amend,
                Phase::Amend,
                Phase::Amend,
                Phase::Confirm,
                Phase::Dispatch,
                Phase::Execute
            ]
        );
        result.work
    };
    let persisted: i64 =
        sqlx::query_scalar("SELECT count(*) FROM work WHERE messenger_message_id=$1")
            .bind(input)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(persisted, 1);
    let rows: Vec<(String,String,bool)>=sqlx::query_as("SELECT instruction,disposition,applied_at IS NOT NULL FROM public.work_amendments WHERE work_id=$1")
        .bind(original).fetch_all(&pool).await.unwrap();
    assert_eq!(
        rows,
        vec![(EXTRA.to_owned(), "AMEND_QUEUED".to_owned(), true)]
    );
    if let Journey::Held { late_topic } = journey {
        let url = format!(
            "{}/api/work/{original}",
            endpoint.split_once("/api/chat/").unwrap().0
        );
        assert_eq!(
            send(client, &format!("{url}/pause"), &sender, &json!({}))
                .await
                .0,
            StatusCode::FORBIDDEN
        );
        sqlx::query("INSERT INTO role_privileges(role_id,privilege_id) SELECT $1,id FROM privileges WHERE code='WORK_EDIT'")
            .bind(source.role).execute(&pool).await.unwrap();
        let (status, paused) = send(client, &format!("{url}/pause"), &sender, &json!({})).await;
        assert_eq!(status, StatusCode::OK, "{paused}");
        assert_eq!(paused["paused"], true);
        let projected = if late_topic {
            Some(classify_input(&pool, &source, input).await)
        } else {
            None
        };
        let (_, again) = send(client, &format!("{url}/pause"), &sender, &json!({})).await;
        assert_eq!(again["revision"], paused["revision"]);
        if let Some(topic) = projected {
            assert_eq!(again["topic_id"], json!(topic));
        }
        slot.rollback().await.unwrap();
        let update = json!({"client_message_id":Uuid::new_v4(),"text":format!("{HELD_DEMAND}{original}"),
            "text_format":"composer","expected_deep":false,"language":"en"});
        let (status, receipt) = send(client, &endpoint, &sender, &update).await;
        assert_eq!(status, StatusCode::CREATED, "{receipt}");
        tokio::time::timeout(Duration::from_secs(22),async {
            loop {
                let ready:bool=sqlx::query_scalar("SELECT EXISTS(SELECT FROM public.work w
                    JOIN public.work_amendments m ON m.work_id=w.id
                    JOIN public.conversation_rounds r ON m.source_id='text:'||r.id::text
                    WHERE w.id=$1 AND w.paused AND w.attempt_count=0 AND m.disposition='AMEND_CURRENT'
                    AND m.instruction=$2 AND r.status='SUCCEEDED')")
                    .bind(original).bind(HELD_EXTRA).fetch_one(&pool).await.unwrap();
                if ready {break;}
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }).await.expect("the additional instruction stayed on the held submission");
        let (status, resumed) = send(client, &format!("{url}/resume"), &sender, &json!({})).await;
        assert_eq!(status, StatusCode::OK, "{resumed}");
        assert_eq!(resumed["paused"], false);
        let finished = tokio::time::timeout(Duration::from_secs(22), async {
            loop {
                if let Some(result) = completed(&pool, input).await {
                    break result;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .expect("the queue resumed the original Work");
        assert_eq!(finished.work, original);
        assert_eq!(finished.status, "SUCCESS");
        assert_eq!(finished.execution.unwrap()["result"], ANSWER);
        return;
    }
    if matches!(journey, Journey::Submit) {
        classify_input(&pool, &source, input).await;
    }
    let before = fixture.calls.lock().unwrap().len();
    fixture.release.add_permits(1);
    let request = json!({"client_message_id":Uuid::new_v4(),"text":REPLACE_DEMAND,"text_format":"composer","expected_deep":false,"language":"en"});
    let (status, receipt) = send(client, &endpoint, &sender, &request).await;
    assert_eq!(status, StatusCode::CREATED, "{receipt}");
    let input = serde_json::from_value(receipt["id"].clone()).unwrap();
    if queued {
        let replacement = acknowledged(&pool, input).await;
        let retired:bool=sqlx::query_scalar(
            "SELECT w.status='ERROR' AND w.attempt_count=0 AND l.notification_state='SKIPPED'
                AND w.data->'_replacement_successor'=to_jsonb($2::uuid)
             FROM public.work w JOIN public.conversation_work_links l ON l.work_id=w.id WHERE w.id=$1"
        ).bind(original).bind(replacement).fetch_one(&pool).await.unwrap();
        assert!(retired);
        if matches!(journey, Journey::ChangedPredecessor) {
            // The replacement only acknowledged the previous run. A new
            // identity on that source voids the stop proof before release.
            let changed=sqlx::query("UPDATE public.work
                SET data=data||jsonb_build_object('_agent_run_identity',jsonb_build_object('request_run_id',$2::uuid))
                WHERE id=$1 AND status='ERROR'")
                .bind(original).bind(Uuid::new_v4()).execute(&pool).await.unwrap();
            assert_eq!(changed.rows_affected(), 1);
            slot.rollback().await.unwrap();
            tokio::time::timeout(Duration::from_secs(22),async {
                loop {
                    let stopped:bool=sqlx::query_scalar("SELECT w.status='ERROR' AND w.lease_token IS NULL
                       AND w.attempt_count=0 AND l.notification_state='SKIPPED' AND w.last_error IS NOT NULL
                       AND NOT EXISTS(SELECT FROM public.work_attempts a WHERE a.work_id=w.id)
                       FROM public.work w JOIN public.conversation_work_links l ON l.work_id=w.id
                       WHERE w.id=$1").bind(replacement).fetch_one(&pool).await.unwrap();
                    if stopped{break}
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            }).await.expect("unverified replacement closed before dispatch");
            assert_eq!(
                &fixture.calls.lock().unwrap()[before..],
                &[
                    Phase::InspectLatest,
                    Phase::Replace,
                    Phase::Replace,
                    Phase::Replace,
                    Phase::Confirm
                ]
            );
            return;
        }
    }
    slot.rollback().await.unwrap();
    let successor = tokio::time::timeout(Duration::from_secs(22), async {
        loop {
            if let Some(item) = completed(&pool, input).await {
                break item;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "missing successor, phases {:?}",
            &fixture.calls.lock().unwrap()[before..]
        )
    });
    assert_eq!(successor.status, "SUCCESS");
    assert_ne!(successor.work, original);
    assert_eq!(
        &fixture.calls.lock().unwrap()[before..],
        &[
            Phase::InspectLatest,
            Phase::Replace,
            Phase::Replace,
            Phase::Replace,
            Phase::Confirm,
            Phase::Dispatch,
            Phase::Execute
        ]
    );
    let linked:i64=sqlx::query_scalar("SELECT count(*) FROM public.work w JOIN public.work old ON w.source_work_id=old.id
        WHERE old.id=$1 AND old.status::text=$3 AND old.data->'_replacement_successor'=to_jsonb(w.id)
        AND w.data#>>'{_replacement,state}'='confirmed' AND w.messenger_message_id=$2")
        .bind(original).bind(input).bind(if queued {"ERROR"}else{"SUCCESS"}).fetch_one(&pool).await.unwrap();
    assert_eq!(linked, 1);
    if queued {
        return;
    }
    let before = fixture.calls.lock().unwrap().len();
    let request = json!({"client_message_id":Uuid::new_v4(),
        "text":format!("{REPLAY_DEMAND}{original}"),
        "text_format":"composer","expected_deep":false,"language":"en"});
    let (status, receipt) = send(client, &endpoint, &sender, &request).await;
    assert_eq!(status, StatusCode::CREATED, "{receipt}");
    let input: Uuid = serde_json::from_value(receipt["id"].clone()).unwrap();
    delivered_without_new_work(&pool, input).await;
    assert_eq!(
        &fixture.calls.lock().unwrap()[before..],
        &[Phase::Inspect, Phase::Replace, Phase::Confirm]
    );
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM public.work WHERE source_work_id=$1")
        .bind(original)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(count, 1);
}

async fn delivered_without_new_work(pool: &PgPool, input: Uuid) {
    let delivered=tokio::time::timeout(Duration::from_secs(22),async {
        loop {
            let finished:Option<(String,i64)>=sqlx::query_as(
                "SELECT r.status,(SELECT count(*) FROM public.conversation_work_links l WHERE l.round_id=r.id)
                 FROM public.conversation_rounds r JOIN public.conversation_round_messages i ON i.round_id=r.id
                 WHERE i.message_id=$1 AND i.role='input' AND r.delivery_state='DELIVERED'"
            ).bind(input).fetch_optional(pool).await.unwrap();
            if let Some(result)=finished{break result}
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }).await.expect("Chat response delivered");
    assert_eq!(delivered, ("SUCCEEDED".to_owned(), 0));
}

async fn check_work_calls(
    client: &reqwest::Client,
    endpoint: &str,
    sender: &str,
    work: Uuid,
    settled: bool,
) {
    let base = endpoint.split_once("/api/chat/").unwrap().0;
    let url = format!("{base}/api/llm-calls?work_id={work}");
    let response = client.get(&url).bearer_auth(sender).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let calls = response.json::<Vec<Value>>().await.unwrap();
    let dispatches: Vec<_> = calls
        .iter()
        .filter(|c| c["purpose"] == "agent.dispatch")
        .collect();
    assert_eq!(dispatches.len(), 1, "Work dispatch history");
    for call in dispatches {
        assert_eq!(call["work_id"], json!(work));
        assert_eq!(call["requested_model"], "decisions");
        assert_eq!(call["call_type"], "dispatch");
        assert_eq!(call["status"], "completed");
        assert!(call.get("is_subscription").is_none());
        let answer: Value = serde_json::from_str(call["response_text"].as_str().unwrap()).unwrap();
        assert_eq!(answer["answers"]["dispatch"]["choice"], "EXEC:high");
        assert_eq!(answer["answers"]["organization"]["choice"], "direct");
        assert!(call["prompt"].as_str().unwrap().contains(PREPARED_CONTEXT));
    }
    if settled {
        assert_eq!(
            calls
                .iter()
                .filter(|c| c["purpose"] == "agent.exec")
                .count(),
            3
        );
        let operations: Vec<_> = calls
            .iter()
            .flat_map(|call| call["tool_calls"].as_array().unwrap())
            .collect();
        assert_eq!(operations.len(), 1);
        assert_eq!(operations[0]["name"], "team_list");
        assert_eq!(operations[0]["arguments"]["search"], "lighthouse team");
        let page = &operations[0]["result"];
        let items = page["items"].as_array().expect("team_list returns a page");
        assert_eq!(page["count"], items.len());
        let response = client
            .get(format!("{base}/api/work/{work}/full"))
            .bearer_auth(sender)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        let full = response.json::<Value>().await.unwrap();
        let steps: Vec<_> = full["execution_result"]["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| m["type"] == "tool")
            .collect();
        assert_eq!(steps.len(), 1, "settled Work operation in execution steps");
        assert_eq!(steps[0]["tool_name"], operations[0]["name"]);
        assert_eq!(steps[0]["stream_id"], operations[0]["id"]);
        assert!(steps[0]["tool_arguments"].is_null());
        assert!(steps[0]["tool_result"].is_null());
        assert!(items.iter().any(|entry| {
            entry["name"]
                .as_str()
                .is_some_and(|name| name.starts_with("Synthetic lighthouse team"))
        }));
    }
    assert!(calls.iter().all(|c| c["work_id"] == json!(work)));
}

async fn check_work_run_trace(
    client: &reqwest::Client,
    endpoint: &str,
    sender: &str,
    input: Uuid,
    finished: bool,
) {
    async fn read(client: &reqwest::Client, url: &str, sender: &str) -> Value {
        let response = client.get(url).bearer_auth(sender).send().await.unwrap();
        let status = response.status();
        let body = response.json::<Value>().await.unwrap();
        assert_eq!(status, StatusCode::OK, "{url} {body}");
        body
    }

    let activity = endpoint.replace("/messages", "/activity");
    let page = read(client, &activity, sender).await;
    let item = page["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| {
            row["message_ids"]
                .as_array()
                .unwrap()
                .contains(&json!(input))
        })
        .expect("Chat input linked to its round");
    let id = item["id"].as_str().unwrap();
    let runtime = &page["runtime"];
    assert_eq!(runtime["round_id"], id);
    assert_eq!(
        runtime["kind"],
        if finished { "finished" } else { "snapshot" }
    );
    assert_eq!(item["tools_used"], json!(["work_run"]), "Chat header");
    assert_eq!(
        runtime["result"]["tools_used"], item["tools_used"],
        "live tools"
    );
    let detail = read(client, &format!("{activity}/{id}"), sender).await;
    assert_eq!(detail["tools_used"], item["tools_used"]);
    let interactions = detail["interactions"].as_array().unwrap();
    assert_eq!(interactions.len(), 1 + usize::from(finished));
    assert_eq!(interactions[0]["kind"], "tool_call");
    assert_eq!(interactions[0]["tool_name"], "work_run");
    assert_eq!(interactions[0]["success"], true);
    if finished {
        assert_eq!(interactions[1]["kind"], "ai_message");
        assert!(item["execution_time"].as_f64().unwrap() > 0.0);
        assert_eq!(runtime["result"]["execution_time"], item["execution_time"]);
        assert_eq!(runtime["result"]["cost"], item["cost"]);
    }
    let base = endpoint.split_once("/api/chat/").unwrap().0;
    let calls = read(
        client,
        &format!("{base}/api/llm-calls?conversation_round_id={id}"),
        sender,
    )
    .await;
    let called: Vec<_> = calls
        .as_array()
        .unwrap()
        .iter()
        .filter(|call| !call["tool_calls"].as_array().unwrap().is_empty())
        .collect();
    assert_eq!(called.len(), 1);
    let operation = &called[0]["tool_calls"][0];
    assert_eq!(operation["name"], "work_run");
    assert_eq!(interactions[0]["tool_call_external_id"], operation["id"]);
    assert_eq!(interactions[0]["arguments"], json!({}));
    assert_eq!(interactions[0]["result"], json!({}));
    assert_eq!(operation["status"], "completed");
    assert_eq!(
        operation["arguments"],
        json!({
            "label": "Synthetic shell", "objective":format!("<p>{PREPARED_CONTEXT}"),"mode":"exec"
        })
    );
    assert_eq!(operation["result"]["action"], "CREATE_NEW");
    assert_eq!(operation["result"]["created"], true);
    assert_eq!(operation["result"]["queued"], true);
    assert_eq!(
        operation["result"]["resource_uri"],
        format!(
            "galaris://work/{}",
            operation["result"]["id"].as_str().unwrap()
        )
    );
    let call_id = called[0]["id"].as_str().unwrap();
    let one = read(client, &format!("{base}/api/llm-calls/{call_id}"), sender).await;
    assert_eq!(one["tool_calls"], called[0]["tool_calls"]);
    let round = read(
        client,
        &format!("{base}/api/conversations/rounds/{id}"),
        sender,
    )
    .await;
    for trace in [&runtime["result"], &round["execution_result"]] {
        assert_eq!(trace["tools_used"], item["tools_used"]);
        let messages = trace["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 1 + usize::from(finished));
        assert_eq!(messages[0]["type"], "tool");
        assert_eq!(messages[0]["tool_name"], "work_run");
        assert_eq!(messages[0]["success"], true);
        assert!(messages[0]["tool_arguments"].is_null());
        assert!(messages[0]["tool_result"].is_null());
        assert_eq!(messages[0]["tool_call_external_id"], operation["id"]);
        assert!(
            operation["id"]
                .as_str()
                .is_some_and(|id| Uuid::parse_str(id).is_ok())
        );
        if finished {
            assert_eq!(messages[1]["type"], "text");
            assert_eq!(messages[1]["content"], interactions[1]["content"]);
        }
    }
    assert_eq!(
        runtime["result"]["messages"][0],
        round["execution_result"]["messages"][0]
    );
}

async fn check_receipt_visibility(
    pool: &PgPool,
    client: &reqwest::Client,
    endpoint: &str,
    sender: &str,
    input: Uuid,
    agent: i32,
) {
    let base = endpoint.split_once("/api/chat/").unwrap().0;
    let (round, call): (Uuid, Uuid) = sqlx::query_as(
        "SELECT l.round_id,c.id FROM public.conversation_round_messages l
         JOIN public.llm_calls c ON c.conversation_round_id=l.round_id
         WHERE l.message_id=$1 AND c.tool_calls->0->>'name'='work_run'",
    )
    .bind(input)
    .fetch_one(pool)
    .await
    .unwrap();
    let compact = client
        .get(format!("{base}/api/llm-calls?agent_run_ids={round}"))
        .bearer_auth(sender)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Vec<Value>>()
        .await
        .unwrap();
    let summary = compact.iter().find(|row| row["id"] == json!(call)).unwrap();
    let tool = &summary["tool_calls"][0];
    assert_eq!(tool["status"], "completed");
    assert!(tool["arguments"].as_object().is_none_or(|o| o.is_empty()));
    assert!(tool["result"].is_null());

    // A previous grant is not authority to reveal the sealed receipt today.
    let changed = sqlx::query(
        "INSERT INTO public.connection_function_state(connection_id,function_name,enabled,state)
         SELECT c.id,'work_run',false,'disabled' FROM public.connections c
         JOIN public.services s ON s.id=c.service_id WHERE c.agent_id=$1 AND s.code='work'",
    )
    .bind(agent)
    .execute(pool)
    .await
    .unwrap();
    assert_eq!(changed.rows_affected(), 1);
    let response = client
        .get(format!("{base}/api/llm-calls/{call}"))
        .bearer_auth(sender)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(response["tool_calls"], summary["tool_calls"]);
}

async fn acknowledged(pool: &PgPool, input: Uuid) -> Uuid {
    tokio::time::timeout(Duration::from_secs(22), async {
        loop {
            let work = sqlx::query_scalar::<_, Uuid>(
                "SELECT w.id FROM public.work w
                JOIN public.conversation_work_links l ON l.work_id=w.id
                JOIN public.conversation_rounds r ON r.id=l.round_id
                WHERE w.messenger_message_id=$1 AND w.status='CREATE' AND w.attempt_count=0
                AND w.lease_token IS NULL AND r.status='SUCCEEDED' AND r.delivery_state='DELIVERED'
                AND l.notification_state='IDLE'",
            )
            .bind(input)
            .fetch_optional(pool)
            .await
            .unwrap();
            if let Some(id) = work {
                break id;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("Work queued before dispatch")
}

async fn completed(pool: &PgPool, input: Uuid) -> Option<CompletedWork> {
    sqlx::query_as(
        "SELECT t.id AS work,l.round_id AS round,o.message_id AS ack,l.notification_message_id AS notice,
                t.agent_id,t.requester_user_id AS requester,t.forced_route,t.forced_effort,t.status::text,
                t.cost,coalesce(t.dispatch_result,'null'::jsonb) AS dispatch,t.execution_result AS execution,t.plan,t.attempt_count,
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
    if model == "synthetic-empty-primary" {
        assert!(request["tools"].as_array().unwrap().iter().any(|t| t["function"]["name"] == "work_run"));
        assert!(!request.to_string().contains("is_subscription"));
        return (StatusCode::PAYMENT_REQUIRED, Json(json!({"error":{"message":"Quota exhausted"}}))).into_response();
    }
    let (phase, fields) = if model == codex::BACKUP && tool["name"] == "final_result" {
        assert!(!request.to_string().contains("is_subscription"));
        assert!(prompt.contains(SUBMIT_DEMAND), "{prompt}");
        (Phase::Prepare, Some(json!({
            "label":PREPARED_LABEL,"objective":format!("<p>{PREPARED_CONTEXT}</p>"),"write_targets":[]
        })))
    } else if model == codex::BACKUP {
        assert!(!request.to_string().contains("is_subscription"));
        assert!(request["tools"].as_array().unwrap().iter().any(|t| t["function"]["name"] == "team_list"));
        assert!(prompt.contains("Synthetic lighthouse team"), "{prompt}");
        (Phase::Execute, None)
    } else if model == LOW_MODEL && prompt.contains(clarification::OTHER_TOPIC) {
        (Phase::Chat, None)
    } else if model == LOW_MODEL
        && request["tools"]
            .as_array()
            .is_some_and(|tools| tools.iter().any(|t| t["function"]["name"] == "work_run"))
    {
        let last = request["messages"].as_array().unwrap().last().unwrap();
        let last_id = last["tool_call_id"].as_str().unwrap_or_default();
        if last_id == "call_shell" {
            let receipt: Value = serde_json::from_str(prompt).unwrap();
            assert_eq!(receipt["created"], true);
            assert_eq!(receipt["queued"], true);
            (Phase::Confirm, None)
        } else if last_id.is_empty() && prompt.contains(HELD_DEMAND) {
            let id = prompt.split_once(HELD_DEMAND).unwrap().1;
            let held = Uuid::parse_str(&id[..36]).unwrap();
            (
                Phase::Inspect,
                Some(json!({"work_id":format!("galaris://work/{held}")})),
            )
        } else if last_id == "held_read" {
            let held: Value = serde_json::from_str(prompt).unwrap();
            assert_eq!(held["amendable"], true);
            assert_eq!(held["operational_state"], "PAUSED");
            (
                Phase::Amend,
                Some(json!({"disposition":"AMEND_CURRENT","objective":HELD_EXTRA,
                "target_work_id":held["resource_uri"],"expected_revision":held["revision"]})),
            )
        } else if last_id == "held_amend" {
            let result: Value = serde_json::from_str(prompt).unwrap();
            assert_eq!(result["action"], "AMEND_CURRENT");
            assert_eq!(result["paused"], true);
            (Phase::Confirm, None)
        } else if last_id.is_empty() && prompt.contains(REPLAY_DEMAND) {
            let id = prompt.split_once(REPLAY_DEMAND).unwrap().1;
            let old = Uuid::parse_str(&id[..36]).unwrap();
            (
                Phase::Inspect,
                Some(json!({"work_id":format!("galaris://work/{old}")})),
            )
        } else if last_id == "previous" {
            let old: Value = serde_json::from_str(prompt).expect(prompt);
            (
                Phase::Replace,
                Some(
                    json!({"disposition":"REPLACE","target_work_id":old["resource_uri"],
                "expected_revision":old["revision"],"label":"Second survey",
                "objective":format!("<p>Second survey. {PREPARED_CONTEXT}"),"mode":"exec"}),
                ),
            )
        } else if last_id == "replay" {
            let result: Value = serde_json::from_str(prompt).expect(prompt);
            assert_eq!(result["action"], "REPLACE");
            assert_eq!(result["created"], false);
            assert_eq!(result["queued"], false);
            assert_eq!(result["status"], "SUCCESS");
            (Phase::Confirm, None)
        } else if last_id.is_empty() && prompt.contains(REPLACE_DEMAND) {
            (Phase::InspectLatest, Some(json!({"limit":1})))
        } else if matches!(
            last_id,
            "latest" | "stale_replace" | "successor" | "same_successor"
        ) {
            let result: Value = serde_json::from_str(prompt).expect(prompt);
            if last_id == "stale_replace" {
                assert_eq!(result["conflict"], "replacement_unavailable");
            }
            if matches!(last_id, "successor" | "same_successor") {
                assert_eq!(result["action"], "REPLACE");
                assert_eq!(result["created"], last_id == "successor");
            }
            if last_id == "same_successor" {
                (Phase::Confirm, None)
            } else {
                let observed = request["messages"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|r| r["tool_call_id"] == "latest")
                    .unwrap();
                let rows: Value =
                    serde_json::from_str(observed["content"].as_str().unwrap()).unwrap();
                let old = &rows[0];
                assert!(matches!(old["status"].as_str(), Some("SUCCESS" | "CREATE")));
                (
                    Phase::Replace,
                    Some(
                        json!({"disposition":"REPLACE","target_work_id":old["resource_uri"],
                    "expected_revision":old["revision"].as_i64().unwrap()+i64::from(last_id=="latest"),"label":"Second survey",
                    "objective":format!("<p>Second survey. {PREPARED_CONTEXT}"),"mode":"exec"}),
                    ),
                )
            }
        } else if last_id.is_empty() || last_id == "submit_once" {
            if last_id.is_empty() {
                assert!(prompt.contains(SUBMIT_DEMAND));
            } else {
                let result: Value = serde_json::from_str(prompt).expect(prompt);
                assert_eq!(result["created"], true);
                assert_eq!(result["queued"], true);
            }
            let mut fields = json!({"label":"Synthetic shell","objective":format!("<p>{PREPARED_CONTEXT}")});
            if !fixture.retry {
                fields["mode"] = json!("exec");
            }
            (Phase::Submit, Some(fields))
        } else if last_id == "submit_again" {
            let result: Value = serde_json::from_str(prompt).expect(prompt);
            assert_eq!(result["created"], false);
            (
                Phase::Inspect,
                Some(json!({"work_id":result["resource_uri"]})),
            )
        } else {
            let result: Value = serde_json::from_str(prompt).expect(prompt);
            let read = request["messages"]
                .as_array()
                .unwrap()
                .iter()
                .find(|r| r["tool_call_id"] == "inspect_work")
                .unwrap();
            let initial: Value = serde_json::from_str(read["content"].as_str().unwrap()).unwrap();
            assert_eq!(initial["amendable"], true);
            if last_id == "stale" {
                assert_eq!(result["conflict"], "amendment_revision_changed");
            }
            if last_id == "amend" || last_id == "repeat" {
                assert_eq!(result["amended"], last_id == "amend");
                assert_eq!(result["action"], "AMEND_QUEUED");
                assert_eq!(
                    result["revision"].as_i64().unwrap(),
                    initial["revision"].as_i64().unwrap() + 1
                );
            }
            if last_id == "repeat" {
                (Phase::Confirm, None)
            } else {
                (
                    Phase::Amend,
                    Some(
                        json!({"disposition":"AMEND_CURRENT","objective":EXTRA,"target_work_id":initial["resource_uri"],
             "expected_revision":initial["revision"].as_i64().unwrap()+i64::from(last_id=="inspect_work")}),
                    ),
                )
            }
        }
    } else {
        assert_eq!(model, LOW_MODEL);
        assert_eq!(tool["name"], "final_result");
        assert!(
            tool["parameters"]["required"]
                .as_array()
                .unwrap()
                .contains(&json!("route"))
        );
        let (route, effort) = if prompt.contains(clarification::DEMAND) {
            ("EXEC", "standard")
        } else if prompt.contains(PLAN_DEMAND) || prompt.contains(PLANNED_DEMAND) {
            ("PLAN", "high")
        } else if prompt.contains(HIGH_DEMAND) || fixture.retry {
            ("EXEC", "high")
        } else {
            assert!(
                prompt.contains(SOURCE_TEXT)
                    || prompt.contains(SUBMIT_DEMAND)
                    || prompt.contains(REPLACE_DEMAND),
                "{prompt}"
            );
            ("EXEC", "standard")
        };
        let mut decision =
            json!({"route":route,"effort":effort,"organization":"direct","language":"en"});
        if prompt.contains(clarification::DETAIL) || fixture.retry {
            decision["organization"] = json!("tracked");
        }
        if prompt.contains(clarification::DEMAND) && !prompt.contains(clarification::FINAL_ANSWER) {
            decision["organization"] = json!(" Clarify ");
            decision["route"] = json!(" exec ");
            decision["clarification_questions"] = if prompt.contains(clarification::FIRST_ANSWER) {
                json!([" WHICH  wing should I cover ? ", "Which exhibit should I summarize?",
                       "Which exhibit should I summarize?"])
            } else {
                json!("Which wing should I cover?")
            };
        } else if prompt.contains(clarification::DEMAND) {
            decision["organization"] = json!("tracked");
        }
        (Phase::Dispatch, Some(decision))
    };
    fixture.calls.lock().unwrap().push(phase);
    if phase == Phase::Dispatch {
        fixture.started.add_permits(1);
        fixture.release.acquire().await.unwrap().forget();
    }
    let (delta, reason) = if matches!(
        phase,
        Phase::Submit
            | Phase::Inspect
            | Phase::Amend
            | Phase::InspectLatest
            | Phase::Replace
    ) {
        let id = match request["messages"].as_array().unwrap().last().unwrap()["tool_call_id"]
            .as_str()
        {
            None if phase == Phase::InspectLatest => "latest",
            None if phase == Phase::Inspect && prompt.contains(HELD_DEMAND) => "held_read",
            Some("held_read") => "held_amend",
            None if phase == Phase::Inspect => "previous",
            Some("previous") => "replay",
            Some("latest") => "stale_replace",
            Some("stale_replace") => "successor",
            Some("successor") => "same_successor",
            None => "submit_once",
            Some("submit_once") => "submit_again",
            Some("submit_again") => "inspect_work",
            Some("inspect_work") => "stale",
            Some("stale") => "amend",
            Some("amend") => "repeat",
            other => panic!("unexpected call {other:?}"),
        };
        let name = if phase == Phase::InspectLatest {
            "work_list"
        } else if phase == Phase::Inspect {
            "work_get"
        } else {
            "work_run"
        };
        (
            json!({"role":"assistant","tool_calls":[{"index":0,"id":id,"type":"function",
        "function":{"name":name,"arguments":fields.unwrap().to_string()}}]}),
            "tool_calls",
        )
    } else if let Some(fields) = fields {
        (
            json!({"role":"assistant","tool_calls":[{"index":0,"id":"plain_work_fixture","type":"function",
                   "function":{"name":"final_result","arguments":fields.to_string()}}]}),
            "tool_calls",
        )
    } else {
        let text = match phase {
            Phase::Chat => "The synthetic gallery opens at ten.",
            Phase::Execute => ANSWER,
            Phase::Confirm => "The synthetic Work has been queued.",
            _ => panic!("unexpected text phase {phase:?}"),
        };
        (json!({"role":"assistant","content":text}), "stop")
    };
    let chunk = json!({"id":"plain_chat_work_fixture","object":"chat.completion.chunk","created":1,
        "model":model,"choices":[{"index":0,"delta":delta,"finish_reason":null}]});
    let output_tokens = 3;
    let end = json!({"id":"plain_chat_work_fixture","object":"chat.completion.chunk","created":1,
        "model":model,"choices":[{"index":0,"delta":{},"finish_reason":reason}],
        "usage":{"prompt_tokens":7,"completion_tokens":output_tokens,"total_tokens":7+output_tokens}});
    (
        [(CONTENT_TYPE, "text/event-stream")],
        format!("data: {chunk}\n\ndata: {end}\n\ndata: [DONE]\n\n"),
    ).into_response()
}
