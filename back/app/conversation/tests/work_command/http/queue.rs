use futures_util::FutureExt;

use crate::app::conversation::execution_port::work::native_router;

use super::*;

const BLOCKER: &str = "Hold the synthetic Work slot until this response is released.";
const WAITING: &str = "Write a synthetic catalogue description for a paper crane.";
const DISPATCH_MODEL: &str = "chat-queue-dispatch-model";
const CAPACITY: &str = "WORK_SCHEDULER_MAX_CONCURRENCY";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Phase {
    Occupier,
    Prepare,
    Dispatch,
    Execute,
}

struct Provider {
    occupied: Semaphore,
    release: Semaphore,
    calls: Mutex<Vec<Phase>>,
}

#[derive(Debug, sqlx::FromRow)]
struct QueuedWork {
    id: Uuid,
    round: Uuid,
    link: Uuid,
    acknowledgement: Uuid,
    requester: i32,
    status: String,
    revision: i32,
    cost: f64,
    attempts: i32,
    unclaimed: bool,
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and the pinned Claude Agent executable"]
async fn postgres_chat_http_work_queues_at_capacity_and_reuses_the_acknowledged_root() {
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
    let former_cap =
        sqlx::query_scalar::<_, Option<String>>("SELECT value FROM public.params WHERE name=$1")
            .bind(CAPACITY)
            .fetch_optional(&pool)
            .await
            .unwrap();
    sqlx::query("INSERT INTO public.params(name,value) VALUES($1,'1') ON CONFLICT(name) DO UPDATE SET value=EXCLUDED.value")
        .bind(CAPACITY).execute(&pool).await.unwrap();
    let outcome = std::panic::AssertUnwindSafe(
        crate::app::llm::fixture_catalog::with_catalog_slot(
            &pool, "anthropic-api", qualify_queue(pool.clone()),
        ),
    )
    .catch_unwind()
    .await;
    if let Some(value) = former_cap {
        sqlx::query("UPDATE public.params SET value=$2 WHERE name=$1")
            .bind(CAPACITY)
            .bind(value)
            .execute(&pool)
            .await
            .unwrap();
    } else {
        sqlx::query("DELETE FROM public.params WHERE name=$1")
            .bind(CAPACITY)
            .execute(&pool)
            .await
            .unwrap();
    }
    if let Err(failure) = outcome {
        std::panic::resume_unwind(failure);
    }
}

async fn qualify_queue(pool: sqlx::PgPool) {
    let provider = Arc::new(Provider {
        occupied: Semaphore::new(0),
        release: Semaphore::new(0),
        calls: Mutex::new(Vec::new()),
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_url = format!("http://{}/v1", listener.local_addr().unwrap());
    let upstream = Router::new()
        .route("/v1/chat/completions", post(dispatch))
        .route("/v1/messages", post(model))
        .route(
            "/v1/messages/count_tokens",
            post(|| async { Json(json!({"input_tokens":7})) }),
        )
        .with_state(provider.clone());
    let upstream = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
    let source = Source::seed(&pool, &upstream_url).await;
    let contact = super::seed_chat_contact(&pool, &source).await;
    let low: i32 = sqlx::query_scalar(
        "INSERT INTO public.llms(llm_provider_id,code,llm_name,label,cost_per_input_token,cost_per_output_token)
         VALUES($1,$2,$3,'Synthetic queue dispatcher',1000,2000) RETURNING id",
    ).bind(source.provider).bind(format!("chat-queue-low-{}",source.room.simple())).bind(DISPATCH_MODEL)
        .fetch_one(&pool).await.unwrap();
    sqlx::query("UPDATE public.llm_profiles p SET text_low_llm_id=$2 FROM public.agents a WHERE a.id=$1 AND a.profile_id=p.id")
        .bind(source.agent).bind(low).execute(&pool).await.unwrap();
    let manager: i32 = sqlx::query_scalar("SELECT user_id FROM public.agents WHERE id=$1")
        .bind(source.agent)
        .fetch_one(&pool)
        .await
        .unwrap();
    let edit_role: i32 =
        sqlx::query_scalar("INSERT INTO public.roles(code) VALUES($1) RETURNING id")
            .bind(format!("work-queue-owner-{}", source.room.simple()))
            .fetch_one(&pool)
            .await
            .unwrap();
    sqlx::query(
        "INSERT INTO public.role_privileges(role_id,privilege_id)
         SELECT $1,id FROM public.privileges WHERE code='WORK_EDIT'",
    )
    .bind(edit_role)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO public.assignments(user_id,role_id,is_default) VALUES($1,$2,true)")
        .bind(manager)
        .bind(edit_role)
        .execute(&pool)
        .await
        .unwrap();

    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".to_owned());
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    anthropic::configure(&pool, source.model, None, &upstream_url, &encryption).await;
    let key = params::auth_key(&pool, &encryption).await.unwrap();
    let sender = token(
        source.requester,
        source.role,
        "requester",
        source.room,
        &key,
    );
    let work_owner = token(manager, edit_role, "manager", source.room, &key);
    let shutdown = CancellationToken::new();
    let inference_shutdown = shutdown.child_token();
    let state = AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: Some(encryption.clone()),
        shutdown: shutdown.clone(),
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:8000").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let chat = format!("{base}/api/chat/rooms/{}/messages", source.room);
    let work_items_url = format!("{base}/api/work");
    let app = crate::chat_fixture::messages()
        .merge(native_router::routes())
        .merge(embedded_anthropic::routes())
        .with_state(state);
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
        .unwrap()
    });
    let worker_handle = tokio::spawn(native_text::serve(
        pool.clone(),
        Some(encryption.clone()),
        shutdown.clone(),
    ));
    let inference = tokio::spawn(worker::serve(
        pool.clone(),
        Some(encryption.clone()),
        inference_shutdown.clone(),
    ));
    let notifications = tokio::spawn(work_notifications::serve(pool.clone(), shutdown.clone()));
    let transport = provider_transport().unwrap();
    let client = transport.inner().unwrap();

    // Fill the slot through the production Work API. Its real model response
    // is held until the Chat Work is durably acknowledged in the queue.
    let blocker = occupy_slot(client, &work_items_url, &work_owner, source.agent, &provider).await;
    let topic = Uuid::new_v4();
    sqlx::query("WITH topic AS (INSERT INTO topics(id,title) VALUES($1,'Synthetic origami') RETURNING id)
        UPDATE messenger_rooms SET topic_id=topic.id FROM topic WHERE messenger_rooms.id=$2")
        .bind(topic).bind(source.room).execute(&pool).await.unwrap();

    let command = json!({
        "client_message_id":Uuid::new_v4(),"text":format!("@work {WAITING}"),"text_format":"composer",
        "expected_deep":false,"language":"en",
    });
    let conflicting = Uuid::new_v4();
    sqlx::query("WITH item AS (
        INSERT INTO public.memory_items(id,owner_agent_id,resource_id,content_hash,
            source_managed,managed_source_kind,managed_source_ref,read_only)
        VALUES($1,$2,$1::uuid::text,repeat('b',64),true,'messenger_contact',$1::uuid::text,true) RETURNING id)
        INSERT INTO public.memory_contact_identities
        (id,owner_agent_id,contact_item_id,identity_kind,namespace,external_id)
        SELECT gen_random_uuid(),$2,id,'messenger','internal',$3 FROM item")
        .bind(conflicting).bind(source.agent).bind(format!("user:{}",source.requester))
        .execute(&pool).await.unwrap();
    assert_eq!(send(client,&chat,&sender,&command).await.0, StatusCode::FORBIDDEN);
    assert!(messages(&pool,source.room).await.is_empty());
    sqlx::query("DELETE FROM public.memory_contact_identities WHERE contact_item_id=$1")
        .bind(conflicting).execute(&pool).await.unwrap();
    let (status, inbound) = send(client, &chat, &sender, &command).await;
    assert_eq!(status, StatusCode::CREATED, "{inbound}");
    assert_eq!(inbound["text"], WAITING);
    let message: Uuid = serde_json::from_value(inbound["id"].clone()).unwrap();
    let queue = await_queued(&pool, message).await;
    super::assert_chat_contact(&pool, queue.id, contact).await;
    assert_eq!(queue.status, "CREATE");
    assert_eq!(queue.requester, source.requester);
    assert!(close_cost(queue.cost, 0.013));
    assert_eq!(queue.attempts, 0);
    assert!(queue.unclaimed);
    let visible_work = response(
        client
            .get(format!("{work_items_url}/{}/full", queue.id))
            .bearer_auth(&work_owner),
        StatusCode::OK,
    )
    .await;
    assert_eq!(visible_work["id"], json!(queue.id));
    assert_eq!(visible_work["status"], "CREATE");
    assert_eq!(visible_work["revision"], queue.revision);
    assert_eq!(visible_work["topic_id"], json!(topic));
    let pause = format!("{work_items_url}/{}/pause", queue.id);
    // The preparation is file-backed, but the acknowledgement is generated
    // by Chat. A different message cannot authorize a hold on this Work.
    let acknowledgement: String =
        sqlx::query_scalar("SELECT text FROM messenger_messages WHERE id=$1")
            .bind(queue.acknowledgement)
            .fetch_one(&pool)
            .await
            .unwrap();
    sqlx::query("UPDATE messenger_messages SET text='Unrelated acknowledgement' WHERE id=$1")
        .bind(queue.acknowledgement)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        send(client, &pause, &work_owner, &json!({})).await.0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        queued(&pool, message).await.unwrap().revision,
        queue.revision
    );
    sqlx::query("UPDATE messenger_messages SET text=$2 WHERE id=$1")
        .bind(queue.acknowledgement)
        .bind(acknowledgement)
        .execute(&pool)
        .await
        .unwrap();
    let (status, held) = send(client, &pause, &work_owner, &json!({})).await;
    assert_eq!(status, StatusCode::OK, "{held}");
    assert_eq!(held["paused"], true);
    // Future messages may move to another topic while this Work is held.
    sqlx::query("UPDATE messenger_rooms SET topic_id=NULL WHERE id=$1")
        .bind(source.room).execute(&pool).await.unwrap();
    let (status, replay) = send(client, &chat, &sender, &command).await;
    assert_eq!(
        (status, &replay["id"]),
        (StatusCode::CREATED, &inbound["id"])
    );
    let repeated = queued(&pool, message).await.unwrap();
    assert_eq!(
        (repeated.id, repeated.link, repeated.acknowledgement),
        (queue.id, queue.link, queue.acknowledgement)
    );
    let room_messages = messages(&pool, source.room).await;
    let [input, ack] = room_messages.as_slice() else {
        panic!("expected one input and acknowledgement: {room_messages:?}")
    };
    assert_eq!((input.id, ack.id), (message, queue.acknowledgement));
    assert!(ack.text.contains(PREPARED_LABEL));
    assert_eq!(
        physical_calls(&pool, queue.round, queue.id).await,
        [("conversation.work_objective".into(), source.model)]
    );
    assert_eq!(work_operations(&pool, queue.id).await, Vec::<String>::new());
    assert_eq!(
        *provider.calls.lock().unwrap(),
        [Phase::Occupier, Phase::Prepare]
    );

    let mut second_command = command.clone();
    second_command["client_message_id"] = json!(Uuid::new_v4());
    let (status, second_input) = send(client, &chat, &sender, &second_command).await;
    assert_eq!(status, StatusCode::CREATED, "{second_input}");
    let second_message: Uuid = serde_json::from_value(second_input["id"].clone()).unwrap();
    let second_queue = await_queued(&pool, second_message).await;
    assert_eq!(second_queue.status, "CREATE");
    assert!(second_queue.unclaimed);
    assert_ne!(second_queue.id, queue.id);
    let cancel = format!("{work_items_url}/{}/cancel", second_queue.id);
    let cancellation = json!({"expected_revision":second_queue.revision});
    assert_eq!(
        send(client, &cancel, &sender, &cancellation).await.0,
        StatusCode::FORBIDDEN
    );
    let stale = json!({"expected_revision":second_queue.revision+1});
    assert_eq!(
        send(client, &cancel, &work_owner, &stale).await.0,
        StatusCode::CONFLICT
    );
    let (status, cancelled) = send(client, &cancel, &work_owner, &cancellation).await;
    assert_eq!(status, StatusCode::OK, "{cancelled}");
    assert_eq!(cancelled["id"], json!(second_queue.id));
    assert_eq!(cancelled["status"], "ERROR");
    let read_cancelled = response(
        client
            .get(format!("{work_items_url}/{}/full", second_queue.id))
            .bearer_auth(&work_owner),
        StatusCode::OK,
    )
    .await;
    assert_eq!(read_cancelled["status"], "ERROR");
    let persisted = queued(&pool, second_message).await.unwrap();
    assert_eq!(persisted.attempts, 0);
    assert!(persisted.unclaimed);
    assert!(close_cost(persisted.cost, 0.013));
    assert_eq!(notification(&pool,second_queue.link).await, ("SKIPPED".into(), None, 0));
    let (status, replay) = send(client, &chat, &sender, &second_command).await;
    assert_eq!(
        (status, &replay["id"]),
        (StatusCode::CREATED, &second_input["id"])
    );

    let revoked = sqlx::query("DELETE FROM public.team_users WHERE team_id=$1 AND user_id=$2")
        .bind(source.team)
        .bind(source.requester)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(revoked.rows_affected(), 1);
    assert_eq!(
        send(client, &chat, &sender, &command).await.0,
        StatusCode::FORBIDDEN
    );
    let mut notices = sqlx::postgres::PgListener::connect_with(&pool).await.unwrap();
    notices.listen(crate::core::websocket::CHANNEL).await.unwrap();
    provider.release.add_permits(1);
    assert_eq!(await_terminal(&pool, blocker).await, "SUCCESS");
    // The paused item is still ineligible. Verify the committed slot signal
    // before resume publishes its own wakeup.
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let notice = notices.recv().await.unwrap();
            let event: serde_json::Value = serde_json::from_str(notice.payload()).unwrap();
            if event["name"] == "chat_work.wake" {
                break;
            }
        }
    }).await.expect("a released native Work slot must wake queued Chat submissions");
    drop(notices);
    let held = queued(&pool, message).await.unwrap();
    assert_eq!(held.attempts, 0);
    let resume = format!("{work_items_url}/{}/resume", queue.id);
    let (status, released) = send(client, &resume, &work_owner, &json!({})).await;
    assert_eq!(status, StatusCode::OK, "{released}");
    assert_eq!(released["paused"], false);
    assert_eq!(await_terminal(&pool, queue.id).await, "SUCCESS");
    let mut transaction = pool.begin().await.unwrap();
    assert!(matches!(
        work_notifications::publish_terminal_work_in(&mut transaction, queue.link).await,
        Err(InferenceError::Forbidden)
    ));
    transaction.rollback().await.unwrap();
    assert_eq!(
        notification(&pool, queue.link).await,
        ("IDLE".into(), None, 0)
    );
    assert_eq!(messages(&pool, source.room).await.len(), 4);
    sqlx::query("INSERT INTO public.team_users(team_id,user_id) VALUES($1,$2)")
        .bind(source.team)
        .bind(source.requester)
        .execute(&pool)
        .await
        .unwrap();
    let delivery = tokio::time::timeout(Duration::from_secs(25), async {
        loop {
            if let Some(receipt) = delivered(&pool, message).await {
                break receipt;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("the released slot admitted the exact queued Work and published its result");
    assert_eq!(
        (delivery.work, delivery.round, delivery.acknowledgement),
        (queue.id, queue.round, queue.acknowledgement)
    );
    let finished = response(
        client
            .get(format!("{work_items_url}/{}/full", queue.id))
            .bearer_auth(&work_owner),
        StatusCode::OK,
    )
    .await;
    assert_eq!(finished["status"], "SUCCESS", "{finished}");
    assert_eq!(finished["topic_id"], json!(topic));
    assert_eq!(finished["execution_result"]["result"], ANSWER);
    assert!(close_cost(finished["cost"].as_f64().unwrap(), 0.039));
    assert_eq!(
        physical_calls(&pool, queue.round, queue.id).await,
        [
            ("conversation.work_objective".into(), source.model),
            ("agent.dispatch".into(), low),
            ("agent.exec".into(), source.model),
        ]
    );
    assert_eq!(
        work_operations(&pool, queue.id).await,
        ["agent.dispatch", "agent.exec"]
    );
    let finished_blocker = response(
        client
            .get(format!("{work_items_url}/{blocker}/full"))
            .bearer_auth(&work_owner),
        StatusCode::OK,
    )
    .await;
    assert_eq!(finished_blocker["status"], "SUCCESS");
    let (status, replay) = send(client, &chat, &sender, &command).await;
    assert_eq!(
        (status, &replay["id"]),
        (StatusCode::CREATED, &inbound["id"])
    );
    let all = messages(&pool, source.room).await;
    assert_eq!(
        all.iter().map(|message| message.id).collect::<Vec<_>>(),
        [
            message,
            queue.acknowledgement,
            second_message,
            second_queue.acknowledgement,
            delivery.notification
        ]
    );
    assert_eq!(all[4].text, ANSWER);
    let linked: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.messenger_messages WHERE messenger_room_id=$1 AND contact_memory_item_id=$2")
        .bind(source.room).bind(contact).fetch_one(&pool).await.unwrap();
    assert_eq!(linked, all.len() as i64);
    let mut replay = pool.begin().await.unwrap();
    assert_eq!(work_notifications::publish_terminal_work_in(&mut replay,queue.link).await.unwrap(),Some(delivery.notification));
    sqlx::query("UPDATE public.messenger_messages SET contact_memory_item_id=$2 WHERE id=$1")
        .bind(delivery.notification).bind(conflicting).execute(&mut *replay).await.unwrap();
    assert_eq!(work_notifications::publish_terminal_work_in(&mut replay,queue.link).await.unwrap(),None);
    replay.rollback().await.unwrap();
    assert!(work_operations(&pool, second_queue.id).await.is_empty());
    assert_eq!(
        physical_calls(&pool, second_queue.round, second_queue.id).await,
        [("conversation.work_objective".into(), source.model)]
    );
    assert_eq!(
        *provider.calls.lock().unwrap(),
        [
            Phase::Occupier,
            Phase::Prepare,
            Phase::Prepare,
            Phase::Dispatch,
            Phase::Execute
        ]
    );

    let second_blocker =
        occupy_slot(client, &work_items_url, &work_owner, source.agent, &provider).await;
    let (missing_message, missing) = submit_queued(&pool, client, &chat, &sender, &command).await;
    let (withdrawn_message, withdrawn) =
        submit_queued(&pool, client, &chat, &sender, &command).await;
    // Reopen the real queue after the worker that witnessed both receipts has
    // stopped. The new worker can recover only the committed Work/Messenger state.
    inference_shutdown.cancel();
    tokio::time::timeout(Duration::from_secs(20), inference)
        .await
        .expect("the first inference worker stopped with the occupier interrupted")
        .unwrap();
    provider.release.add_permits(1);
    await_terminal(&pool, second_blocker).await;
    for (input, previously_queued) in [(missing_message, &missing), (withdrawn_message, &withdrawn)]
    {
        let persisted = queued(&pool, input).await.unwrap();
        assert_eq!(
            (persisted.id, persisted.link, persisted.acknowledgement),
            (
                previously_queued.id,
                previously_queued.link,
                previously_queued.acknowledgement
            )
        );
        assert_eq!(persisted.status, "CREATE");
        assert!(persisted.unclaimed);
    }
    let removed = sqlx::query(
        "UPDATE public.llm_profiles p SET text_standard_llm_id=NULL
         FROM public.agents a WHERE a.id=$1 AND a.profile_id=p.id AND p.text_standard_llm_id=$2",
    )
    .bind(source.agent)
    .bind(source.model)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(removed.rows_affected(), 1);
    let deleted = sqlx::query(
        "UPDATE public.messenger_messages SET deleted_at=clock_timestamp()
         WHERE id=$1 AND messenger_room_id=$2 AND direction='inbound' AND deleted_at IS NULL",
    )
    .bind(withdrawn_message)
    .bind(source.room)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(deleted.rows_affected(), 1);

    let inference = tokio::spawn(worker::serve(
        pool.clone(),
        Some(encryption),
        shutdown.child_token(),
    ));
    let (missing_status, withdrawn_status) = tokio::join!(
        await_terminal(&pool, missing.id),
        await_terminal(&pool, withdrawn.id),
    );
    assert_eq!(
        (missing_status.as_str(), withdrawn_status.as_str()),
        ("ERROR", "ERROR")
    );
    let ((shape, message_id, attempt_count), withdrawn_notice) = tokio::join!(
        await_notification(&pool, missing.link),
        await_notification(&pool, withdrawn.link),
    );
    assert_eq!((shape.as_str(), attempt_count), ("DELIVERED", 0));
    let notice = message_id.unwrap();
    assert_eq!(withdrawn_notice, ("SKIPPED".into(), None, 0));
    for (input, original) in [(missing_message, &missing), (withdrawn_message, &withdrawn)] {
        let persisted = queued(&pool, input).await.unwrap();
        assert_eq!(persisted.id, original.id);
        assert_eq!(persisted.attempts, 0);
        assert!(persisted.unclaimed);
        assert!(close_cost(persisted.cost, 0.013));
        assert!(work_operations(&pool, persisted.id).await.is_empty());
        assert_eq!(
            physical_calls(&pool, persisted.round, persisted.id).await,
            [("conversation.work_objective".into(), source.model)]
        );
    }
    let delivered = messages(&pool, source.room).await;
    let mut expected = all.iter().map(|message| message.id).collect::<Vec<_>>();
    expected.extend([missing_message, missing.acknowledgement, withdrawn.acknowledgement, notice]);
    assert_eq!(
        delivered.iter().map(|row| row.id).collect::<Vec<_>>(),
        expected
    );
    let failure = &delivered.last().unwrap().text;
    assert!(failure.contains("could not start"));
    assert!(failure.contains("Standard text") && failure.contains("Models in use"));
    let feedback: String = sqlx::query_scalar("SELECT feedback FROM public.work WHERE id=$1")
        .bind(missing.id).fetch_one(&pool).await.unwrap();
    assert!(feedback.contains("Standard text"));
    assert_eq!(
        *provider.calls.lock().unwrap(),
        [
            Phase::Occupier,
            Phase::Prepare,
            Phase::Prepare,
            Phase::Dispatch,
            Phase::Execute,
            Phase::Occupier,
            Phase::Prepare,
            Phase::Prepare
        ]
    );
    sqlx::query(
        "UPDATE public.llm_profiles p SET text_standard_llm_id=$2
         FROM public.agents a WHERE a.id=$1 AND a.profile_id=p.id AND p.text_standard_llm_id IS NULL",
    ).bind(source.agent).bind(source.model).execute(&pool).await.unwrap();

    shutdown.cancel();
    worker_handle.await.unwrap();
    inference.await.unwrap();
    notifications.await.unwrap();
    server.abort();
    upstream.abort();
}

async fn occupy_slot(
    client: &reqwest::Client,
    work_items_url: &str,
    work_owner: &str,
    agent: i32,
    provider: &Provider,
) -> Uuid {
    let blocker = response(client.post(work_items_url).bearer_auth(work_owner)
        .header(CONTENT_TYPE,"application/json").header("X-Editorial-Profile-Version","1")
        .body(json!({"label":"Synthetic capacity occupier","objective":format!("<p>{BLOCKER}</p>"),
                     "agent_id":agent,"forced_route":"EXEC","forced_effort":"standard"}).to_string()),
        StatusCode::CREATED).await;
    let blocker: Uuid = serde_json::from_value(blocker["id"].clone()).unwrap();
    let started = response(
        client
            .post(format!("{work_items_url}/{blocker}/run"))
            .bearer_auth(work_owner),
        StatusCode::OK,
    )
    .await;
    assert_eq!(started["status"], "EXEC");
    tokio::time::timeout(Duration::from_secs(20), provider.occupied.acquire())
        .await
        .expect("the real slot occupier reached the provider")
        .unwrap()
        .forget();
    blocker
}

async fn submit_queued(
    pool: &PgPool,
    client: &reqwest::Client,
    url: &str,
    bearer: &str,
    template: &Value,
) -> (Uuid, QueuedWork) {
    let mut command = template.clone();
    command["client_message_id"] = json!(Uuid::new_v4());
    let (status, inbound) = send(client, url, bearer, &command).await;
    assert_eq!(status, StatusCode::CREATED, "{inbound}");
    let message: Uuid = serde_json::from_value(inbound["id"].clone()).unwrap();
    let work = await_queued(pool, message).await;
    assert_eq!(work.status, "CREATE");
    assert!(work.unclaimed);
    (message, work)
}

async fn await_terminal(pool: &PgPool, work: Uuid) -> String {
    tokio::time::timeout(Duration::from_secs(25), async {
        loop {
            let status: String =
                sqlx::query_scalar("SELECT status::text FROM public.work WHERE id=$1")
                    .bind(work)
                    .fetch_one(pool)
                    .await
                    .unwrap();
            if matches!(status.as_str(), "SUCCESS" | "ERROR") {
                break status;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("the committed Work reached terminal settlement")
}

async fn notification(pool: &PgPool, link: Uuid) -> (String, Option<Uuid>, i32) {
    sqlx::query_as(
        "SELECT notification_state,notification_message_id,notification_work_attempt_count
         FROM public.conversation_work_links WHERE id=$1",
    )
    .bind(link)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn await_notification(pool: &PgPool, link: Uuid) -> (String, Option<Uuid>, i32) {
    tokio::time::timeout(Duration::from_secs(25), async {
        loop {
            let current = notification(pool, link).await;
            if matches!(current.0.as_str(), "DELIVERED" | "SKIPPED") {
                break current;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("the native Messenger notifier settled the queue failure")
}

async fn await_queued(pool: &PgPool, input: Uuid) -> QueuedWork {
    tokio::time::timeout(Duration::from_secs(25), async {
        loop {
            if let Some(work) = queued(pool, input).await {
                break work;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("preparation committed a queued Work while capacity was occupied")
}

async fn queued(pool: &PgPool, input: Uuid) -> Option<QueuedWork> {
    sqlx::query_as(
        "SELECT t.id,l.round_id AS round,l.id AS link,o.message_id AS acknowledgement,
                t.requester_user_id AS requester,t.status::text,t.revision,t.cost,t.attempt_count AS attempts,
                t.lease_token IS NULL AND t.lease_expires_at IS NULL
                    AND NOT EXISTS (SELECT FROM public.work_attempts a WHERE a.work_id=t.id) AS unclaimed
         FROM public.work t JOIN public.conversation_work_links l ON l.work_id=t.id
         JOIN public.conversation_round_messages o ON o.round_id=l.round_id AND o.role='output' AND o.sequence=1
         WHERE t.messenger_message_id=$1",
    ).bind(input).fetch_optional(pool).await.unwrap()
}

async fn physical_calls(pool: &PgPool, round: Uuid, work: Uuid) -> Vec<(String, i32)> {
    sqlx::query_as(
        "SELECT purpose,llm_id FROM public.llm_calls WHERE conversation_round_id=$1 OR work_id=$2
         ORDER BY started_at,id",
    )
    .bind(round)
    .bind(work)
    .fetch_all(pool)
    .await
    .unwrap()
}

async fn work_operations(pool: &PgPool, work: Uuid) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT request->>'purpose' FROM public.llm_inferences
         WHERE authority->>'source_kind'='work' AND authority->>'source_id'=$1 ORDER BY created_at,id",
    ).bind(work.to_string()).fetch_all(pool).await.unwrap()
}

async fn response(request: reqwest::RequestBuilder, expected: StatusCode) -> Value {
    let response = request.send().await.unwrap();
    let code = response.status();
    let body = response.text().await.unwrap();
    assert_eq!(code, expected, "{body}");
    serde_json::from_str(&body).unwrap()
}

async fn model(
    State(provider): State<Arc<Provider>>,
    headers: axum::http::HeaderMap,
    Json(request): Json<Value>,
) -> impl IntoResponse {
    assert_eq!(headers["x-api-key"], anthropic::SECRET);
    assert_eq!(request["model"], anthropic::EXECUTOR);
    let prompt = request["messages"].to_string();
    let phase = if request["tools"][0]["name"] == "final_result" {
        assert!(prompt.contains(WAITING), "{prompt}");
        Phase::Prepare
    } else if prompt.contains(BLOCKER) {
        Phase::Occupier
    } else {
        // The team requester must not inherit the owner's tools.
        assert!(request["tools"].is_null() || request["tools"] == json!([]));
        assert!(prompt.contains(WAITING) && prompt.contains(PREPARED_CONTEXT), "{prompt}");
        Phase::Execute
    };
    let step = {
        let mut calls = provider.calls.lock().unwrap();
        calls.push(phase);
        calls.len() as u64
    };
    if phase == Phase::Occupier {
        provider.occupied.add_permits(1);
        provider.release.acquire().await.unwrap().forget();
    }
    let (block, delta, reason) = if phase == Phase::Prepare {
        let fields = json!({"label":PREPARED_LABEL,"objective":format!("<p>{PREPARED_CONTEXT}</p>"),"write_targets":[]});
        (
            json!({"type":"tool_use","id":"queued_work_fixture","name":"final_result","input":{}}),
            json!({"type":"input_json_delta","partial_json":fields.to_string()}),
            "tool_use",
        )
    } else {
        (
            json!({"type":"text","text":""}),
            json!({"type":"text_delta","text":ANSWER}),
            "end_turn",
        )
    };
    anthropic::message(anthropic::EXECUTOR, step, block, delta, reason, (7, 3))
}

async fn dispatch(
    State(provider): State<Arc<Provider>>,
    Json(request): Json<Value>,
) -> impl IntoResponse {
    let model = request["model"].as_str().unwrap();
    assert_eq!(model, DISPATCH_MODEL);
    assert_eq!(request["tools"][0]["function"]["name"], "final_result");
    assert!(request["messages"].to_string().contains(WAITING));
    provider.calls.lock().unwrap().push(Phase::Dispatch);
    let fields = json!({"route":"EXEC","effort":"standard","organization":"direct","language":"en"});
    let delta = json!({"role":"assistant","tool_calls":[{"index":0,"id":"queued_dispatch","type":"function",
        "function":{"name":"final_result","arguments":fields.to_string()}}]});
    let reason = "tool_calls";
    let chunk = json!({"id":"queued_chat_work_fixture","object":"chat.completion.chunk","created":1,
        "model":model,"choices":[{"index":0,"delta":delta,"finish_reason":null}]});
    let end = json!({"id":"queued_chat_work_fixture","object":"chat.completion.chunk","created":1,
        "model":model,"choices":[{"index":0,"delta":{},"finish_reason":reason}],
        "usage":{"prompt_tokens":7,"completion_tokens":3,"total_tokens":10}});
    (
        [(CONTENT_TYPE, "text/event-stream")],
        format!("data: {chunk}\n\ndata: {end}\n\ndata: [DONE]\n\n"),
    )
}
