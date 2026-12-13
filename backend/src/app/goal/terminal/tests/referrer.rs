use super::*;
use crate::app::goal::mcp::question;

async fn provider(
    State(calls): State<Arc<AtomicUsize>>,
    Json(request): Json<Value>,
) -> ([(axum::http::HeaderName, &'static str); 1], String) {
    if calls.load(Ordering::SeqCst) == 0 {
        return model(State(calls), Json(request)).await;
    }
    let turn = calls.fetch_add(1, Ordering::SeqCst);
    if turn == 1 {
        assert!(
            request["tools"]
                .as_array()
                .unwrap()
                .iter()
                .any(|t| t["function"]["name"] == "goal_ask_referrer")
        );
        return review::stream(
            json!({"role":"assistant","tool_calls":[{"index":0,"id":"ask-confirm","type":"function",
            "function":{"name":"goal_ask_referrer","arguments":json!({"question":"Which option?"}).to_string()}}]}),
            "tool_calls",
        );
    }
    assert_eq!(turn, 2);
    assert!(request["messages"].to_string().contains("Option Amber"));
    assert!(request["tools"].as_array().is_none_or(Vec::is_empty));
    review::stream(json!({"role":"assistant","content":OBSERVED}), "stop")
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL rust_test and local HTTP"]
async fn postgres_goal_referrer_waits_reminds_and_resumes_once()
-> Result<(), Box<dyn std::error::Error>> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let pool = PgPoolOptions::new()
        .max_connections(12)
        .connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?)
        .await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await?,
        "rust_test"
    );
    let (owner, token) = user(&pool, &["GOAL_EDIT", "CHAT_ACCESS", "CHAT_SEND"]).await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let calls = Arc::new(AtomicUsize::new(0));
    let (agent, _, _) = agent_fixture(
        &pool,
        owner,
        owner,
        format!("http://{}/v1", listener.local_addr()?),
    )
    .await?;
    let upstream = Router::new()
        .route("/v1/chat/completions", post(provider))
        .with_state(calls.clone());
    let model = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".into());
    let key = Arc::new(Encryption::from_master_key(Some(&master), false)?);
    let stop = CancellationToken::new();
    let app = routes()
        .merge(crate::app::chat::message_router::routes())
        .with_state(AppState {
            pool: pool.clone(),
            secure_cookies: false,
            encryption: Some(key.clone()),
            shutdown: stop.clone(),
        });
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}/api", socket.local_addr()?);
    let server = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
    let client = Client::builder().no_proxy().build()?;
    sqlx::query("INSERT INTO services(code,label,description,connection_schema) VALUES('goal','Goal','','{}'),('chat','Chat','','{}') ON CONFLICT(code) DO NOTHING").execute(&pool).await?;
    let account:i32=sqlx::query_scalar("INSERT INTO connections(service_id,agent_id,active) SELECT id,$1,true FROM services WHERE code='goal' RETURNING id").bind(agent).fetch_one(&pool).await?;
    let chat:i32=sqlx::query_scalar("INSERT INTO connections(service_id,agent_id,active) SELECT id,$1,true FROM services WHERE code='chat' RETURNING id").bind(agent).fetch_one(&pool).await?;
    let (status,result)=call(&client,Method::POST,&format!("{base}/goals"),Some(&token),Some(json!({"title":"Confirm option","agent_id":agent,"description":"<p>Verify the selected option.</p>","referrer_max_reminders":1,
    "referrer":{"type":"MESSENGER","connection_id":chat,"user_id":format!("user:{owner}"),"display_name":"Owner"}}))).await;
    assert_eq!(status, StatusCode::CREATED, "{result}");
    let goal = Uuid::parse_str(result["id"].as_str().unwrap())?;
    let (status, result) = call(
        &client,
        Method::POST,
        &format!("{base}/goals/{goal}/run-now"),
        Some(&token),
        Some(json!({"expected_revision":result["revision"]})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{result}");
    let ticker = tokio::spawn(serve_manual_runs(pool.clone(), key.clone(), stop.clone()));
    let scheduler = tokio::spawn(native_text::serve(
        pool.clone(),
        Some(key.clone()),
        stop.clone(),
    ));
    let worker = tokio::spawn(worker::serve(pool.clone(), Some(key.clone()), stop.clone()));
    let pending=tokio::time::timeout(Duration::from_secs(22),async{
   loop{
    if let Some(record)=sqlx::query_as::<_,(Uuid,Uuid,String)>("SELECT w.id,c.id,i.room_id FROM public.work w JOIN public.work c ON c.parent_id=w.id
     JOIN public.messenger_interactions i ON i.metadata->'await_work_id'=to_jsonb(c.id)
     WHERE w.goal_id=$1 AND w.status='DISPATCH' AND w.paused AND w.lease_token IS NULL AND c.paused AND i.status='PENDING'").bind(goal).fetch_optional(&pool).await.unwrap(){break record}
    tokio::time::sleep(Duration::from_millis(100)).await;
   }
 }).await;
    let (work, child, room) = pending.expect("missing private Goal question");
    for _ in 0..2 {
        sqlx::query("UPDATE public.work SET data=jsonb_set(data,'{awaiting_reply,next_action_at}',to_jsonb(clock_timestamp()-interval '1 minute')) WHERE id=$1").bind(child).execute(&pool).await?;
        question::advance(&pool).await?;
    }
    let count:i64=sqlx::query_scalar("SELECT count(*) FROM messenger_messages WHERE messenger_room_id::text=$1 AND direction='outbound'").bind(&room).fetch_one(&pool).await?;
    assert_eq!(count, 2);
    let state: String = sqlx::query_scalar("SELECT status::text FROM goals WHERE id=$1")
        .bind(goal)
        .fetch_one(&pool)
        .await?;
    assert_eq!(state, "PAUSED");
    let path = format!("{base}/chat/rooms/{room}/messages");
    let answer =
        json!({"client_message_id":Uuid::new_v4(),"text":"Option Amber","expected_deep":false});
    sqlx::query("UPDATE connections SET active=false WHERE id=$1")
        .bind(account)
        .execute(&pool)
        .await?;
    let (status, result) = call(
        &client,
        Method::POST,
        &path,
        Some(&token),
        Some(answer.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{result}");
    sqlx::query("UPDATE connections SET active=true WHERE id=$1")
        .bind(account)
        .execute(&pool)
        .await?;
    let (status, result) = call(
        &client,
        Method::POST,
        &path,
        Some(&token),
        Some(answer.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{result}");
    let (status, _) = call(&client, Method::POST, &path, Some(&token), Some(answer)).await;
    assert!(status.is_success());
    let state = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let status: String = sqlx::query_scalar("SELECT status::text FROM work WHERE id=$1")
                .bind(work)
                .fetch_one(&pool)
                .await
                .unwrap();
            if matches!(status.as_str(), "SUCCESS" | "ERROR") {
                break status;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await?;
    stop.cancel();
    ticker.await?;
    scheduler.await?;
    worker.await?;
    model.abort();
    server.abort();
    assert_eq!(state, "SUCCESS");
    assert_eq!(calls.load(Ordering::SeqCst), 3);
    Ok(())
}
