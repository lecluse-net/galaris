use crate::app::chat::activity_router;

use super::*;

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_chat_http_work_preparation_stops_before_and_during_provider_call() {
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
    let provider = Arc::new(Provider {
        started: Semaphore::new(0),
        release: Semaphore::new(0),
        calls: Mutex::new(Vec::new()),
        reasoning: Mutex::new(Vec::new()),
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_url = format!("http://{}/v1", listener.local_addr().unwrap());
    let upstream = Router::new()
        .route("/v1/chat/completions", post(model))
        .with_state(provider.clone());
    let upstream = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
    let source = Source::seed(&pool, &upstream_url).await;
    sqlx::query(
        "INSERT INTO public.role_privileges (role_id,privilege_id)
         SELECT $1,id FROM public.privileges WHERE code='CHAT_ACCESS'",
    )
    .bind(source.role)
    .execute(&pool)
    .await
    .unwrap();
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
    let app = message_router::routes()
        .merge(activity_router::routes())
        .with_state(AppState {
            pool: pool.clone(),
            secure_cookies: false,
            encryption: Some(encryption.clone()),
            shutdown: shutdown.clone(),
        });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let room = format!(
        "http://{}/api/chat/rooms/{}",
        listener.local_addr().unwrap(),
        source.room
    );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let transport = provider_transport().unwrap();
    let client = transport.inner().unwrap();

    let mut inference = None;
    for in_flight in [false, true] {
        let body = json!({
            "client_message_id":Uuid::new_v4(),"text":COMMAND,"text_format":"composer",
            "expected_deep":false,"language":"en",
        });
        let (status, accepted) = send(client, &format!("{room}/messages"), &sender, &body).await;
        assert_eq!(status, StatusCode::CREATED, "{accepted}");
        let input: Uuid = serde_json::from_value(accepted["id"].clone()).unwrap();
        if in_flight {
            inference = Some(tokio::spawn(worker::serve(
                pool.clone(),
                Some(encryption.clone()),
                shutdown.clone(),
            )));
            tokio::time::timeout(Duration::from_secs(20), provider.started.acquire())
                .await
                .expect("preparation reached the provider before the stop")
                .unwrap()
                .forget();
        }
        let activity = client
            .get(format!("{room}/activity"))
            .bearer_auth(&sender)
            .send()
            .await
            .unwrap();
        assert_eq!(activity.status(), StatusCode::OK);
        let page: Value = activity.json().await.unwrap();
        let round = page["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|round| {
                round["message_ids"]
                    .as_array()
                    .unwrap()
                    .contains(&json!(input))
            })
            .expect("activity reports the preparation round");
        assert_eq!(round["status"], "RUNNING");
        assert_eq!(round["available_actions"], json!(["pause", "stop", "restart"]));
        let round: Uuid = serde_json::from_value(round["id"].clone()).unwrap();
        let endpoint = format!("{room}/activity/{round}/control");
        let command = json!({"action":"stop","expected_attempt":1});
        assert_eq!(
            send(client, &endpoint, &outsider, &command).await.0,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            send(
                client,
                &endpoint,
                &sender,
                &json!({"action":"pause","expected_attempt":0})
            )
            .await
            .0,
            StatusCode::CONFLICT,
        );
        assert_eq!(
            send(
                client,
                &endpoint,
                &sender,
                &json!({"action":"stop","expected_attempt":0})
            )
            .await
            .0,
            StatusCode::CONFLICT,
        );
        let (status, receipt) = send(client, &endpoint, &sender, &command).await;
        assert_eq!(status, StatusCode::OK, "{receipt}");
        if in_flight {
            assert_eq!(receipt["control_action"], "stop");
        } else {
            assert_eq!(receipt["status"], "CANCELLED");
        }
        let stopped = tokio::time::timeout(Duration::from_secs(25), async {
            loop {
                let state: (String, String, String, bool) = sqlx::query_as(
                    "SELECT r.status,r.delivery_state,a.status,r.lease_token IS NULL
                     FROM public.conversation_rounds r JOIN public.conversation_round_attempts a
                       ON a.round_id=r.id AND a.attempt_number=r.attempt_count WHERE r.id=$1",
                )
                .bind(round)
                .fetch_one(&pool)
                .await
                .unwrap();
                if state.0 == "CANCELLED" {
                    break state;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .expect("the stop is acknowledged before the supplier can reply");
        assert_eq!(
            (&*stopped.1, &*stopped.2, stopped.3),
            ("SKIPPED", "USER_STOPPED", true)
        );
        let (status, repeated) = send(client, &endpoint, &sender, &command).await;
        assert_eq!(status, StatusCode::OK, "{repeated}");
        assert_eq!(repeated["status"], "CANCELLED");
        assert_eq!(
            sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM public.work WHERE messenger_message_id=$1"
            )
            .bind(input)
            .fetch_one(&pool)
            .await
            .unwrap(),
            0
        );
        let physical: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM public.llm_calls WHERE conversation_round_id=$1",
        )
        .bind(round)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(physical, i64::from(in_flight));
        if !in_flight {
            let (status, fresh) = send(client, &endpoint, &sender,
                &json!({"action":"restart","expected_attempt":1})).await;
            assert_eq!(status, StatusCode::OK, "{fresh}");
            let next: Uuid = serde_json::from_value(fresh["round_id"].clone()).unwrap();
            assert_ne!(next, round);
            let stop_next = format!("{room}/activity/{next}/control");
            let (status, paused) = send(client, &stop_next, &sender,
                &json!({"action":"pause","expected_attempt":1})).await;
            assert_eq!(status, StatusCode::OK, "{paused}");
            assert_eq!(paused["status"], "PAUSED");
            let (status, resumed) = send(client, &stop_next, &sender,
                &json!({"action":"resume","expected_attempt":1})).await;
            assert_eq!(status, StatusCode::OK, "{resumed}");
            assert_eq!(resumed["status"], "RUNNING");
            assert_eq!(send(client, &stop_next, &sender, &command).await.0, StatusCode::CONFLICT);
            let (status, stopped) = send(client, &stop_next, &sender,
                &json!({"action":"stop","expected_attempt":2})).await;
            assert_eq!(status, StatusCode::OK, "{stopped}");
            assert_eq!(stopped["status"], "CANCELLED");
        }
    }
    provider.release.add_permits(1);
    shutdown.cancel();
    inference.unwrap().await.unwrap();
    assert!(
        messages(&pool, source.room)
            .await
            .iter()
            .all(|message| message.direction == "inbound")
    );
    assert_eq!(*provider.calls.lock().unwrap(), [Stage::Preparation]);
    server.abort();
    upstream.abort();
}
