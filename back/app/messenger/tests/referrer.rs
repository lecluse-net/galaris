use super::*;
use crate::app::goal::mcp::question;
#[path = "referrer/external.rs"]
mod external;

async fn provider(
    State(calls): State<Arc<AtomicUsize>>,
    Json(request): Json<Value>,
) -> ([(axum::http::HeaderName, &'static str); 1], String) {
    // Ordinary Chat and dispatch use the low model.
    if request["messages"].to_string().contains("Group review") {
        assert!(
            request["messages"]
                .to_string()
                .contains("group chat visible to all participants")
        );
        assert!(!request["messages"].to_string().contains("Start review"));
        return review::stream(json!({"role":"assistant","content":"Group ready"}), "stop");
    }
    if request["messages"].to_string().contains("Start review")
        && request["tools"].as_array().is_none_or(Vec::is_empty)
        && matches!(calls.load(Ordering::SeqCst), 0 | 3)
    {
        return review::stream(
            json!({"role":"assistant","content":"Ready to review"}),
            "stop",
        );
    }
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    model(State(calls), Json(request)).await
}

async fn execution(
    State(calls): State<Arc<AtomicUsize>>,
    axum::Extension(internal): axum::Extension<bool>,
    headers: axum::http::HeaderMap,
    Json(request): Json<Value>,
) -> axum::response::Response {
    use embedded_anthropic::fixture;

    assert_eq!(headers["x-api-key"], executor::KEY);
    assert_eq!(request["model"], executor::MODEL);
    let messages = request["messages"].to_string();
    if messages.contains("Decision questions (JSON):") {
        // The configured text fallback is a decision, not a new Goal turn.
        if messages.contains("provider outage") {
            use axum::response::IntoResponse;
            return axum::http::StatusCode::BAD_REQUEST.into_response();
        }
        let selection = json!({"selections":{"reply":"none"}});
        if let Some(name) = request["tools"][0]["name"].as_str() {
            return fixture::propose(executor::MODEL, 1, name, selection);
        }
        return fixture::answer(executor::MODEL, 1, &selection.to_string());
    }
    if let Some((_, rest)) = messages.split_once("Read observed attachment [") {
        let uri = rest.split_once(']').unwrap().0;
        let last = request["messages"].as_array().unwrap().last().unwrap();
        let reply = last["content"]
            .as_array()
            .and_then(|blocks| blocks.iter().find(|block| block["type"] == "tool_result"));
        let (step, tool) = if let Some(reply) = reply {
            let page: Value = serde_json::from_str(fixture::prompt(&reply["content"])).unwrap();
            assert_eq!(page["uri"], uri);
            if page.get("content").is_some() {
                assert_eq!(page["content"], "ZGlhZ3JhbSBkYXRh");
                return fixture::answer(executor::MODEL, 3, "Attachment received.");
            }
            assert_eq!(page["name"], "diagram.png");
            assert_eq!(page["size"], 12);
            (2, "file_read")
        } else {
            (1, "file_info")
        };
        assert!(
            request["tools"]
                .as_array()
                .unwrap()
                .iter()
                .any(|t| t["name"] == tool)
        );
        return fixture::propose(executor::MODEL, step, tool, json!({"uri":uri}));
    }
    let turn = calls.fetch_add(1, Ordering::SeqCst);
    if turn == 1 {
        let name = "mcp__galaris__goal_ask_referrer";
        assert!(
            request["tools"]
                .as_array()
                .is_some_and(|tools| tools.iter().any(|t| t["name"] == name)),
            "missing authorized Goal question"
        );
        return fixture::propose(
            executor::MODEL,
            turn,
            name,
            json!({"question":if internal {
                format!("Which option? {} password=synthetic-secret", "x".repeat(8_001))
            } else {
                "Which option?".to_owned()
            }}),
        );
    }
    assert_eq!(turn, 2);
    assert!(messages.contains("Option Amber"));
    if internal {
        assert!(messages.contains("end of extended response"));
        assert!(!messages.contains("synthetic-answer"));
    }
    assert!(request["tools"].as_array().is_none_or(Vec::is_empty));
    fixture::answer(executor::MODEL, turn, OBSERVED)
}
#[tokio::test]
#[ignore = "requires disposable PostgreSQL and the pinned Claude Agent executable"]
async fn postgres_goal_referrer_waits_reminds_and_resumes_once()
-> Result<(), Box<dyn std::error::Error>> {
    crate::subscribe_response_events();
    crate::core::tls::install_default();
    let pool = PgPoolOptions::new()
        .max_connections(12)
        .connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?)
        .await?;
    for (delegated, platform) in [
        (false, "internal"),
        (true, "internal"),
        (true, "matrix"),
        (true, "telegram"),
        (true, "whatsapp"),
        #[cfg(room_polling)]
        (true, env!("ROOM_PROTOCOL")),
        (true, "one_bot"),
    ] {
        let exercise = exercise_referrer(pool.clone(), delegated, platform,false);
        with_catalog_slot(&pool, "anthropic-api", exercise).await?;
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL and the pinned Claude Agent executable"]
async fn postgres_ask_question_matches_unquoted_matrix_answer() -> Result<(), Box<dyn std::error::Error>> {
    unquoted("matrix").await
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL and the pinned Claude Agent executable"]
async fn postgres_ask_question_matches_unquoted_telegram_answer() -> Result<(), Box<dyn std::error::Error>> {
    unquoted("telegram").await
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL and the pinned Claude Agent executable"]
async fn postgres_ask_question_matches_unquoted_whatsapp_answer() -> Result<(), Box<dyn std::error::Error>> {
    unquoted("whatsapp").await
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL and the pinned Claude Agent executable"]
async fn postgres_ask_question_matches_unquoted_one_bot_answer() -> Result<(), Box<dyn std::error::Error>> {
    unquoted("one_bot").await
}

#[cfg(room_polling)]
#[tokio::test]
#[ignore = "requires disposable PostgreSQL and the pinned Claude Agent executable"]
async fn postgres_ask_question_matches_unquoted_talk_answer() -> Result<(), Box<dyn std::error::Error>> {
    unquoted(env!("ROOM_PROTOCOL")).await
}

async fn unquoted(platform: &'static str) -> Result<(), Box<dyn std::error::Error>> {
    crate::subscribe_response_events();
    crate::core::tls::install_default();
    let pool=PgPoolOptions::new().max_connections(12).connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
    with_catalog_slot(&pool,"anthropic-api",exercise_referrer(pool.clone(),true,platform,true)).await
}

async fn decision(Json(request): Json<Value>) -> (axum::http::StatusCode, Json<Value>) {
    use axum::http::StatusCode;
    assert!(request["questions"]["reply"]["criteria"]["0"].as_str().unwrap().contains("Which option?"));
    let state = request["state"].as_str().unwrap();
    if state.contains("provider outage") {
        return (StatusCode::SERVICE_UNAVAILABLE, Json(json!({"error":"Unavailable"})));
    }
    if state.contains("broken response") {
        return (StatusCode::OK, Json(json!({"answers":null})));
    }
    let answer = if state.contains("Option Amber") {
        "0"
    } else if state.contains("unknown choice") {
        "999"
    } else {
        "none"
    };
    (StatusCode::OK, Json(json!({"model":"fixture-decision","id":"fixture",
        "answers":{"reply":{"choice":answer}},"usage":{"input_tokens":8,"output_tokens":2}})))
}

async fn exercise_referrer(
    pool: PgPool,
    delegated: bool,
    platform: &'static str,
    implicit:bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let (owner, token) = user(&pool, &["GOAL_EDIT", "CHAT_ACCESS", "CHAT_SEND"]).await;
    let (reviewer, answer_token) = if delegated {
        user(&pool, &["CHAT_ACCESS", "CHAT_SEND"]).await
    } else {
        (owner, token.clone())
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let calls = Arc::new(AtomicUsize::new(0));
    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".into());
    let key = Arc::new(Encryption::from_master_key(Some(&master), false)?);
    let endpoint = format!("http://{}/v1", listener.local_addr()?);
    let standard = executor::install(&pool, &endpoint, &key).await?;
    let (agent, _, _) = agent_fixture(&pool, owner, reviewer, endpoint, standard).await?;
    if delegated {
        let team: i32 = sqlx::query_scalar(
            "INSERT INTO agent_groups(name,description) VALUES($1,'Synthetic review') RETURNING id",
        )
        .bind(format!("Review {}", Uuid::new_v4()))
        .fetch_one(&pool)
        .await?;
        sqlx::query("INSERT INTO agent_teams(agent_id,team_id) VALUES($1,$2)")
            .bind(agent).bind(team).execute(&pool).await?;
        sqlx::query("INSERT INTO team_users(team_id,user_id) VALUES($1,$2)")
            .bind(team).bind(reviewer).execute(&pool).await?;
    }
    let homeserver = format!("http://{}", listener.local_addr()?);
    let upstream = Router::new()
        .fallback(external::upstream)
        .layer(axum::Extension(Arc::new(AtomicUsize::new(0))))
        .route("/v1/chat/completions", post(provider))
        .route("/v1/messages", post(execution))
        .route("/v1/systemone",post(decision))
        .route(
            "/v1/messages/count_tokens",
            post(embedded_anthropic::fixture::count_tokens),
        )
        .layer(axum::Extension(platform == "internal"))
        .with_state(calls.clone());
    let model = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
    let stop = CancellationToken::new();
    let app = routes()
        .merge(embedded_anthropic::routes())
        .merge(crate::app::chat::message_router::routes())
        .merge(crate::app::messenger::webhook_routes())
        .with_state(AppState {
            pool: pool.clone(),
            secure_cookies: false,
            encryption: Some(key.clone()),
            shutdown: stop.clone(),
        });
    let socket = tokio::net::TcpListener::bind("127.0.0.1:8000").await?;
    let base = format!("http://{}/api", socket.local_addr()?);
    let server = tokio::spawn(async move {
        axum::serve(
            socket,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
        .unwrap()
    });
    let client = Client::builder().no_proxy().build()?;
    sqlx::query("INSERT INTO services(code,label,description,connection_schema) VALUES('goal','Goal','','{}'),('chat','Chat','','{}') ON CONFLICT(code) DO NOTHING").execute(&pool).await?;
    let account:i32=sqlx::query_scalar("INSERT INTO connections(service_id,agent_id,active) SELECT id,$1,true FROM services WHERE code='goal' RETURNING id").bind(agent).fetch_one(&pool).await?;
    let chat:i32=sqlx::query_scalar("INSERT INTO connections(service_id,agent_id,active) SELECT id,$1,true FROM services WHERE code='chat' RETURNING id").bind(agent).fetch_one(&pool).await?;
    let previous = crate::core::params::stored_value(&pool, "MESSENGER_ENABLED_CHANNELS").await?;
    let graph = crate::core::params::stored_value(&pool, "MESSENGER_WHATSAPP_GRAPH_URL").await?;
    let external = platform != "internal";
    let channel = if external {
        Some(external::setup(&pool, &key, agent, reviewer, &homeserver, platform,&base).await?)
    } else {
        None
    };
    let adapter = if let Some(scope)=channel.filter(|s|s.protocol=="one_bot"){
        Some(external::adapter(&pool,&key,scope,reviewer,&base,implicit).await?)
    }else{None};
    if let Some(scope)=channel.filter(|s|matches!(s.protocol,"whatsapp"|"one_bot")){
        let shutdown=CancellationToken::new();
        let state=AppState{pool:pool.clone(),encryption:Some(key.clone()),secure_cookies:false,shutdown:shutdown.clone()};
        let dispatch=tokio::spawn(crate::app::conversation::execution::serve_external_text(state,shutdown.clone()));
        let inference=tokio::spawn(worker::serve(pool.clone(),Some(key.clone()),shutdown.clone()));
        let delivery=tokio::time::timeout(Duration::from_secs(16),async{
            loop {
                let records:Vec<(String,String)>=sqlx::query_as("SELECT r.delivery_state,m.text FROM conversation_rounds r
                    JOIN messenger_rooms room ON room.id=r.room_id
                    JOIN conversation_round_messages l ON l.round_id=r.id AND l.role='output'
                    JOIN messenger_messages m ON m.id=l.message_id AND m.direction='outbound' AND m.status='sent'
                    WHERE room.connection_id=$1 ORDER BY room.kind").bind(scope.connection_id).fetch_all(&pool).await.unwrap();
                if platform == "one_bot" {
                    let skipped:i64=sqlx::query_scalar("SELECT count(*) FROM conversation_rounds r
                        JOIN messenger_rooms room ON room.id=r.room_id
                        WHERE room.connection_id=$1 AND room.external_id IN ('group:departed','group:removed')
                          AND r.delivery_state='SKIPPED' AND r.attempt_count=1
                          AND r.last_error IS NULL AND r.lease_token IS NULL")
                        .bind(scope.connection_id).fetch_one(&pool).await.unwrap();
                    if records.len() >= 2 && skipped == 2 { break records }
                } else if !records.is_empty() { break records }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }).await;
        shutdown.cancel();
        dispatch.await?;
        inference.await?;
        let mut expected=vec![("DELIVERED".to_owned(),"Ready to review".to_owned())];
        if platform=="one_bot"{
            expected.push(("DELIVERED".to_owned(),"Group ready".to_owned()));
            let files: Vec<(String,String,i64)>=sqlx::query_as("SELECT m.room_id,f.kind,f.size_bytes
                FROM messenger_messages m JOIN messenger_message_files l ON l.message_id=m.id
                JOIN messenger_files f ON f.id=l.file_id WHERE m.connection_id=$1 AND m.remote_message_id='-101'
                AND m.status='received' ORDER BY l.position").bind(scope.connection_id).fetch_all(&pool).await?;
            assert_eq!(files,vec![("group:reviewer".into(),"image".into(),12),("group:reviewer".into(),"audio".into(),20)]);
            assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM messenger_messages WHERE connection_id=$1").bind(scope.connection_id).fetch_one(&pool).await?,7);
        }
        assert_eq!(delivery.expect("missing external reply"),expected);
    }
    let (connection, peer) = channel.map_or((chat, format!("user:{reviewer}")), |c| {
        (c.connection_id, external::peer(platform).to_owned())
    });
    let (status,result)=call(&client,Method::POST,&format!("{base}/goals"),Some(&token),Some(json!({"title":format!("Confirm option {}", "x".repeat(300)),"agent_id":agent,"description":"<p>Verify the selected option.</p>","referrer_max_reminders":1,
    "referrer":{"type":"MESSENGER","connection_id":connection,"user_id":peer,"display_name":"Reviewer"}}))).await;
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
    let ticker = tokio::spawn(crate::bridge::telegram::live::POLLING_PEER.scope(
        homeserver.clone(), serve_manual_runs(pool.clone(), key.clone(), stop.clone()),
    ));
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
    if let Some(channel) = channel {
        if implicit {
            sqlx::query(r#"WITH p AS (
                INSERT INTO llm_providers(name,provider_type,base_url,api_key)
                VALUES(gen_random_uuid()::text,'decision',$1,'synthetic-decision-key') RETURNING id
            ), m AS (
                INSERT INTO llms(llm_provider_id,code,llm_name,label,primary_capability,service_capabilities)
                SELECT id,gen_random_uuid()::text,'fixture-decision','Synthetic decision','decision','["decision"]' FROM p RETURNING id
            ) UPDATE llm_profiles SET decision_llm_id=m.id FROM m WHERE llm_profiles.id=(SELECT profile_id FROM agents WHERE id=$2)"#)
                .bind(format!("{homeserver}/v1")).bind(agent).execute(&pool).await?;
        }
        external::reply(&pool, channel, &room, child, &base,implicit).await?;
    } else {
        let (title, body): (String, String) = sqlx::query_as(
            "SELECT title,body FROM messenger_interactions WHERE room_id=$1 AND kind='goal_referrer_question'"
        ).bind(&room).fetch_one(&pool).await?;
        assert!(title.ends_with(&"x".repeat(300)));
        assert!(body.contains(&"x".repeat(8_001)));
        assert!(body.ends_with("password=[redacted]"));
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
        let mut answer =
            json!({"client_message_id":Uuid::new_v4(),"text":format!("Option Amber {} password=synthetic-answer end of extended response","y".repeat(8_001)),"expected_deep":false});
        if delegated {
            let reminder: Uuid = sqlx::query_scalar(
                "SELECT r.id FROM messenger_messages r JOIN messenger_messages p
               ON p.messenger_room_id=r.messenger_room_id AND p.remote_message_id=r.reply_to
             WHERE r.messenger_room_id::text=$1 AND r.direction='outbound'
               AND r.metadata->'interaction_reminder_prompt'=to_jsonb(p.id)",
            )
            .bind(&room)
            .fetch_one(&pool)
            .await?;
            answer["reply_to_message_id"] = json!(reminder);
            let (status, _) = call(
                &client,
                Method::POST,
                &path,
                Some(&token),
                Some(answer.clone()),
            )
            .await;
            assert!(matches!(
                status,
                StatusCode::NOT_FOUND | StatusCode::FORBIDDEN
            ));
        }
        sqlx::query("UPDATE connections SET active=false WHERE id=$1")
            .bind(account)
            .execute(&pool)
            .await?;
        let (status, result) = call(
            &client,
            Method::POST,
            &path,
            Some(&answer_token),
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
            Some(&answer_token),
            Some(answer.clone()),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{result}");
        let (original, delivered, received): (String, String, String) = sqlx::query_as(
            "SELECT m.text,i.resolution->>'text',c.feedback FROM messenger_interactions i
             JOIN messenger_messages m ON m.id::text=i.resolution->>'message_id'
             JOIN work c ON i.metadata->'await_work_id'=to_jsonb(c.id)
             WHERE c.id=$1 AND i.kind='goal_referrer_question' AND i.status='RESOLVED'",
        )
        .bind(child)
        .fetch_one(&pool)
        .await?;
        assert_eq!(original, answer["text"].as_str().unwrap());
        assert_eq!(received, delivered);
        assert_eq!(
            delivered,
            original.replace("synthetic-answer", "[redacted]")
        );
        let (status, _) = call(
            &client,
            Method::POST,
            &path,
            Some(&answer_token),
            Some(answer),
        )
        .await;
        assert!(status.is_success());
    }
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
    if implicit {
        let answers: Vec<(String, Option<String>, bool)> = sqlx::query_as(
            "SELECT m.text,m.reply_to,EXISTS(SELECT FROM conversation_round_messages l
               WHERE l.message_id=m.id AND l.role='input')
             FROM messenger_interactions i JOIN messenger_messages m
               ON i.resolution->'message_id'=to_jsonb(m.id) AND m.metadata->'native_goal_reply'=to_jsonb(i.id)
             WHERE i.metadata->'await_work_id'=to_jsonb($1::uuid) AND i.status='RESOLVED'
               AND m.status='admitted' AND NOT m.metadata ? 'question_matching'")
            .bind(child).fetch_all(&pool).await?;
        assert_eq!(answers, vec![("Option Amber".into(), None, false)], "{platform}");
    }
    if let Some(scope) = channel.filter(|s| s.protocol == "telegram") {
        external::late_reply(&pool, scope).await?;
    }
    if let Some(scope) = channel.filter(|s| !implicit && Some(s.protocol) == crate::modules::ROOM_PROTOCOL) {
        external::reopen(&pool, &key, scope, &room).await?;
        let channel_state=AppState{pool:pool.clone(),encryption:Some(key.clone()),secure_cookies:false,shutdown:stop.clone()};
        // Wait for the first empty scan before enabling Talk. A wake must
        // establish the cursor before the five-second offline fallback.
        sqlx::query("UPDATE connections SET active=false WHERE id=$1")
            .bind(scope.connection_id).execute(&pool).await?;
        let scanned = CancellationToken::new();
        let ready = scanned.clone();
        let mut idle = channel_state.clone();
        idle.pool = PgPoolOptions::new()
            .after_release(move |_, _| {
                ready.cancel();
                Box::pin(async { Ok(true) })
            })
            .connect_lazy_with((*pool.connect_options()).clone());
        let seed = CancellationToken::new();
        let listener = tokio::spawn(crate::app::messenger::external_reply::serve_inbox(idle, seed.clone()));
        tokio::time::timeout(Duration::from_secs(5), scanned.cancelled()).await?;
        sqlx::query("UPDATE connections SET active=true WHERE id=$1")
            .bind(scope.connection_id).execute(&pool).await?;
        crate::app::signals::LISTENERS.wake();
        tokio::time::timeout(Duration::from_secs(3),async{
            while !sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM messenger_listener_state
                WHERE connection_id=$1 AND protocol_cursors#>>'{talk_live,rooms,review}'='15')")
                .bind(scope.connection_id).fetch_one(&pool).await.unwrap(){
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }).await?;
        // Restart between discovery and the first new message.
        seed.cancel();
        listener.await?;
        let shutdown=CancellationToken::new();
        let dispatch=tokio::spawn(crate::app::conversation::execution::serve_external_text(channel_state.clone(),shutdown.clone()));
        let delivered=tokio::time::timeout(Duration::from_secs(15),async{
            loop {
                let found=sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM messenger_messages m
                    JOIN conversation_round_messages l ON m.id=l.message_id AND l.role='output'
                    JOIN conversation_rounds r ON r.id=l.round_id AND r.delivery_state='DELIVERED'
                    WHERE m.connection_id=$1 AND m.remote_message_id='21' AND m.text='Ready to review')")
                    .bind(scope.connection_id).fetch_one(&pool).await.unwrap();
                if found && sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM messenger_messages
                    WHERE connection_id=$1 AND remote_message_id='81')")
                    .bind(scope.connection_id).fetch_one(&pool).await.unwrap() {break}
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }).await;
        shutdown.cancel();
        dispatch.await?;
        delivered.expect("missing live Talk reply after restart");
        let ids:Vec<String>=sqlx::query_scalar("SELECT remote_message_id FROM messenger_messages WHERE connection_id=$1 ORDER BY remote_message_id")
            .bind(scope.connection_id).fetch_all(&pool).await?;
        assert_eq!(ids, ["10", "11", "12", "15", "18", "20", "21", "81"]);
        assert!(
            sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT FROM messenger_messages m
             JOIN messenger_rooms room ON room.id=m.messenger_room_id
             JOIN conversation_round_messages l ON m.id=l.message_id AND l.role='input'
             JOIN conversation_rounds r ON r.id=l.round_id
             WHERE m.connection_id=$1 AND m.remote_message_id='81' AND m.text='## Question'
             AND room.kind='group' AND r.status='PAUSED' AND r.contact_authorization_pending)"
            )
            .bind(scope.connection_id)
            .fetch_one(&pool)
            .await?
        );
        let files: Vec<(String, String, i64)> = sqlx::query_as(
            "SELECT f.external_identifier,f.name,(SELECT count(*) FROM file_observation_repairs o
                JOIN services s ON s.id=m.service_id WHERE o.connection_id=m.connection_id
                AND o.payload#>>'{result,uri}'=s.code||'://review/'||f.id::text)
             FROM messenger_messages m JOIN messenger_message_files l ON l.message_id=m.id
             JOIN messenger_files f ON f.id=l.file_id AND f.connection_id=m.connection_id
             WHERE m.connection_id=$1 AND m.remote_message_id='20' AND m.status='received'
               AND jsonb_array_length(m.attachments)=2
               AND NOT EXISTS(SELECT FROM conversation_round_messages r WHERE r.message_id=m.id)
             ORDER BY f.external_identifier")
            .bind(scope.connection_id).fetch_all(&pool).await?;
        assert_eq!(files,vec![("51".into(),"Agenda.txt".into(),1),("52".into(),"Map.png".into(),1)]);
        use crate::app::messenger::{archived_accounts,download_archive};
        use tokio::io::AsyncReadExt;
        let uri:String=sqlx::query_scalar("SELECT payload#>>'{result,uri}' FROM file_observation_repairs
            WHERE connection_id=$1 AND payload#>>'{result,name}'='Agenda.txt'")
            .bind(scope.connection_id).fetch_one(&pool).await?;
        let read=||download_archive(&channel_state,agent,scope.connection_id,&uri,12);
        let mut bytes=Vec::new();
        read().await?.expect("missing received Talk attachment").read_to_end(&mut bytes).await?;
        assert_eq!(bytes,b"First agenda");
        let mut db=pool.acquire().await?;
        assert!(archived_accounts(&mut db,agent,Some(&key),&[]).await?.contains(&scope.connection_id));
        sqlx::query("UPDATE connection_params SET param_value='replacement' WHERE connection_id=$1 AND param_name='user_id'")
            .bind(scope.connection_id).execute(&mut *db).await?;
        assert!(read().await?.is_none(),"replaced account supplied a different file for the original URI");
        assert!(!archived_accounts(&mut db,agent,Some(&key),&[]).await?.contains(&scope.connection_id));
        sqlx::query("UPDATE connection_params SET param_value=CASE WHEN param_name='user_id' THEN 'helper' ELSE $2 END
            WHERE connection_id=$1 AND param_name IN ('user_id','token')")
            .bind(scope.connection_id).bind(key.encrypt("synthetic-rotated-password")).execute(&mut *db).await?;
        assert!(read().await?.is_some(),"credential renewal preserves the receiving account");
        sqlx::query("UPDATE services SET messenger_config=jsonb_set(messenger_config,'{settings,base_url}',to_jsonb($2::text))
            WHERE id=$1").bind(scope.service_id).bind(format!("{homeserver}/changed")).execute(&mut *db).await?;
        assert!(!archived_accounts(&mut db,agent,Some(&key),&[]).await?.contains(&scope.connection_id));
    }
    if let Some(adapter)=adapter {
        let scope=channel.unwrap();
        external::read_files(&pool,reviewer,&key,scope).await?;
        adapter.abort();
        let count:i64=sqlx::query_scalar("SELECT count(*) FROM messenger_messages WHERE connection_id=$1 AND direction='outbound' AND status='sent' AND metadata ? 'native_goal_question'")
            .bind(scope.connection_id).fetch_one(&pool).await?;
        assert_eq!(count,2);
    }
    stop.cancel();
    ticker.await?;
    scheduler.await?;
    worker.await?;
    model.abort();
    server.abort();
    let _ = server.await;
    if platform == "whatsapp" {
        sqlx::query("UPDATE params SET value=$1 WHERE name='MESSENGER_WHATSAPP_GRAPH_URL'")
            .bind(graph).execute(&pool).await?;
    }
    if external {
        sqlx::query("UPDATE params SET value=$1 WHERE name='MESSENGER_ENABLED_CHANNELS'")
            .bind(previous)
            .execute(&pool)
            .await?;
    }
    assert_eq!(state, "SUCCESS");
    assert_eq!(calls.load(Ordering::SeqCst), 3);
    native_text::input::assert_answered_run(&pool, work, 2, 2).await?;
    Ok(())
}
