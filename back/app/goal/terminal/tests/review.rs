use super::*;
use crate::app::goal::calendar;

async fn provider(
    State(calls): State<Arc<AtomicUsize>>,
    headers: axum::http::HeaderMap,
    Json(request): Json<Value>,
) -> axum::response::Response {
    use embedded_anthropic::fixture;

    assert_eq!(headers["x-api-key"], executor::KEY);
    assert_eq!(request["model"], executor::MODEL);
    assert_eq!(request["stream"], true);
    let turn = calls.fetch_add(1, Ordering::SeqCst);
    let tools = request["tools"].as_array().expect("weekly tools");
    for name in ["goal_retrospective_evidence", "goal_retrospective_record"] {
        let wire = format!("mcp__galaris__{name}");
        assert!(tools.iter().any(|t| t["name"] == wire), "{name}");
    }
    assert!(tools.iter().all(|t| {
        t["name"]
            .as_str()
            .and_then(|s| s.strip_prefix("mcp__galaris__"))
            .is_some_and(|s| {
                s.starts_with("goal_retrospective_") || matches!(s, "skills_list" | "services_list")
            })
    }));
    match turn {
        1 => fixture::propose(
            executor::MODEL,
            turn,
            "mcp__galaris__goal_retrospective_evidence",
            json!({}),
        ),
        2 => {
            assert!(request["messages"].to_string().contains("goal_revision"));
            fixture::propose(
                executor::MODEL,
                turn,
                "mcp__galaris__goal_retrospective_record",
                json!({"expected_revision":2,"tracking_content":"<p>Cycle <strong>complete</strong>.</p><ul><li>Inventory checked</li></ul>"}),
            )
        }
        3 => fixture::answer(executor::MODEL, turn, OBSERVED),
        _ => panic!("unexpected weekly provider turn {turn}"),
    }
}
pub(super) fn stream(
    delta: Value,
    reason: &str,
) -> ([(axum::http::HeaderName, &'static str); 1], String) {
    let first = json!({"id":"review","object":"chat.completion.chunk","created":1,"model":"synthetic-work","choices":[{"index":0,"delta":delta,"finish_reason":null}]});
    let last = json!({"id":"review","object":"chat.completion.chunk","created":1,"model":"synthetic-work","choices":[{"index":0,"delta":{},"finish_reason":reason}],"usage":{"prompt_tokens":7,"completion_tokens":3,"total_tokens":10}});
    (
        [(CONTENT_TYPE, "text/event-stream")],
        format!("data: {first}\n\ndata: {last}\n\ndata: [DONE]\n\n"),
    )
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL and the pinned Claude Agent executable"]
async fn postgres_goal_weekly_cycle_reaches_its_private_tracking_document()
-> Result<(), Box<dyn std::error::Error>> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let pool = PgPoolOptions::new()
        .max_connections(12)
        .connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?)
        .await?;
    with_catalog_slot(&pool, "anthropic-api", weekly_cycle(pool.clone())).await
}

async fn weekly_cycle(pool: PgPool) -> Result<(), Box<dyn std::error::Error>> {
    let (owner, _) = user(&pool, &["GOAL_EDIT"]).await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let calls = Arc::new(AtomicUsize::new(0));
    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".into());
    let key = Arc::new(Encryption::from_master_key(Some(&master), false)?);
    let endpoint = format!("http://{}/v1", listener.local_addr()?);
    let execution = executor::install(&pool, &endpoint, &key).await?;
    let (agent, _, _) = agent_fixture(&pool, owner, owner, endpoint, execution).await?;
    let router = Router::new()
        .route("/v1/chat/completions", post(model))
        .route("/v1/messages", post(provider))
        .route(
            "/v1/messages/count_tokens",
            post(embedded_anthropic::fixture::count_tokens),
        )
        .with_state(calls.clone());
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let mut tx = pool.begin().await?;
    let goal =
        crate::app::goal::initialize_retrospective(&mut tx, owner, agent, &Default::default())
            .await
            .expect("weekly goal")
            .unwrap();
    sqlx::query("UPDATE public.goal_calendar_plans SET next_at=statement_timestamp()-interval '10 seconds' WHERE goal_id=$1").bind(goal).execute(&mut *tx).await?;
    tx.commit().await?;
    let due = crate::app::goal::schedule::Schedule::load(&pool).await?;
    assert!(due.materialize);
    calendar::advance(&pool, &key, &mut None, &due).await?;
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM goal_cycles WHERE goal_id=$1")
            .bind(goal)
            .fetch_one(&pool)
            .await?,
        0
    );
    sqlx::query("INSERT INTO services(code,label,description,connection_schema) VALUES('goal','Goal','','{}') ON CONFLICT(code) DO NOTHING").execute(&pool).await?;
    sqlx::query("INSERT INTO connections(service_id,agent_id,active) SELECT id,$1,true FROM services WHERE code='goal'").bind(agent).execute(&pool).await?;
    let waiting = crate::app::goal::schedule::Schedule::load(&pool).await?;
    assert!(waiting.automatic);
    calendar::advance(&pool, &key, &mut None, &waiting).await?;
    calendar::advance(&pool, &key, &mut None, &waiting).await?;
    let work: Vec<Uuid> = sqlx::query_scalar("SELECT work_id FROM goal_cycles WHERE goal_id=$1")
        .bind(goal)
        .fetch_all(&pool)
        .await?;
    assert_eq!(work.len(), 1);
    let stop = CancellationToken::new();
    let gateway = embedded_anthropic::fixture::gateway(&pool, &key, &stop).await?;
    let scheduler = tokio::spawn(native_text::serve(
        pool.clone(),
        Some(key.clone()),
        stop.clone(),
    ));
    let inference = tokio::spawn(worker::serve(pool.clone(), Some(key.clone()), stop.clone()));
    let status = tokio::time::timeout(Duration::from_secs(25), async {
        loop {
            let status: String = sqlx::query_scalar("SELECT status::text FROM work WHERE id=$1")
                .bind(work[0])
                .fetch_one(&pool)
                .await
                .unwrap();
            if matches!(status.as_str(), "SUCCESS" | "ERROR") {
                break status;
            }
            tokio::time::sleep(Duration::from_millis(75)).await;
        }
    })
    .await;
    stop.cancel();
    scheduler.await?;
    inference.await?;
    server.abort();
    gateway.abort();
    assert_eq!(status?, "SUCCESS", "calls={}", calls.load(Ordering::SeqCst));
    assert_eq!(calls.load(Ordering::SeqCst), 4);
    advance(&pool, Some(&key), &mut None).await?;
    let (verdict,content):(String,String)=sqlx::query_as("SELECT c.verdict::text,d.content FROM goal_cycles c JOIN goals g ON g.id=c.goal_id JOIN documents d ON d.id=g.tracking_document_id WHERE c.goal_id=$1").bind(goal).fetch_one(&pool).await?;
    assert_eq!(verdict, "CONTINUE");
    assert_eq!(
        content,
        "<p>Cycle <strong>complete</strong>.</p><ul><li>Inventory checked</li></ul>"
    );
    Ok(())
}
