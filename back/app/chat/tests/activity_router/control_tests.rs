use std::{
    convert::Infallible,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

use axum::{body::Body, response::IntoResponse, routing::post};
use serde_json::{Value, json};
use sqlx::{PgPool, postgres::PgPoolOptions};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use super::*;
use crate::{
    app::{
        chat::{
            history_router::{self, tests::get_during_write},
            message_router::{
                self,
                tests::{create_room, new_user, token},
            },
        },
        conversation::execution::{self, Projection},
        inference::contracts::{AIResult, InferenceRequest},
        inference::{
            transport::provider_transport,
            store::{InferenceAuthority, InferenceState, InferenceStore},
            worker,
        },
    },
    core::{crypto::Encryption, params},
};

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL integration database after DbAdmin"]
async fn postgres_chat_stop_suppresses_live_and_durable_unpublished_replies() {
    let url = std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap();
    let pool = PgPoolOptions::new()
        .max_connections(6)
        .connect(&url)
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test"
    );
    let room = Uuid::new_v4();
    let unique = room.simple();
    let (owner, owner_email) = new_user(&pool, &format!("stop-owner-{unique}")).await;
    let (other, other_email) = new_user(&pool, &format!("stop-outside-{unique}")).await;
    let writer = role(
        &pool,
        &format!("stop-send-{unique}"),
        &["CHAT_SEND", "CHAT_ACCESS"],
    )
    .await;
    let reader = role(&pool, &format!("stop-read-{unique}"), &["CHAT_ACCESS"]).await;
    sqlx::query("INSERT INTO public.assignments (user_id, role_id, is_default) VALUES ($1,$2,true),($1,$3,false),($4,$2,true)")
        .bind(owner).bind(writer).bind(reader).bind(other).execute(&pool).await.unwrap();
    let upstream_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream = format!("http://{}/v1", upstream_listener.local_addr().unwrap());
    let provider = Arc::new(Provider::default());
    let upstream_work = tokio::spawn({
        let server = Router::new()
            .route("/v1/chat/completions", post(model))
            .with_state(provider.clone());
        async move { axum::serve(upstream_listener, server).await.unwrap() }
    });
    let (agent, connection, _, _) = create_room(&pool, room, owner, &upstream).await;
    // Keep cancellation coverage for an already visible public fragment.
    crate::app::skill::disable_shared_for_test(&pool, agent)
        .await
        .unwrap();
    sqlx::query("UPDATE public.messenger_rooms SET external_id=$2 WHERE id=$1")
        .bind(room)
        .bind(format!("chat:direct:{agent}:{owner}:{room}"))
        .execute(&pool)
        .await
        .unwrap();
    let other_room = Uuid::new_v4();
    sqlx::query("INSERT INTO public.messenger_rooms (id,connection_id,external_id,label,kind,conversation_type)
                 VALUES ($1,$2,$3,'Another fixture','direct','text')")
        .bind(other_room).bind(connection).bind(other_room.to_string()).execute(&pool).await.unwrap();
    sqlx::query(
        "INSERT INTO public.messenger_room_users (room_id,user_id,role)
                 SELECT $1,user_id,role FROM public.messenger_room_users WHERE room_id=$2",
    )
    .bind(other_room)
    .bind(room)
    .execute(&pool)
    .await
    .unwrap();
    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".into());
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let key = params::auth_key(&pool, &encryption).await.unwrap();
    let owner_token = token(owner, &owner_email, writer, &key);
    let reader_token = token(owner, &owner_email, reader, &key);
    let other_token = token(other, &other_email, writer, &key);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/api/chat/rooms", listener.local_addr().unwrap());
    let shutdown = CancellationToken::new();
    let state = AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: Some(encryption.clone()),
        shutdown: shutdown.clone(),
    };
    let router = routes()
        .merge(message_router::routes())
        .merge(history_router::routes())
        .with_state(state.clone());
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let transport = provider_transport().unwrap();
    let client = transport.inner().unwrap();
    let endpoint = format!("{base}/{room}");
    let activity = format!("{endpoint}/activity");
    let store = InferenceStore::new(pool.clone());
    // Keep the worker's future off the stack of this multi-turn HTTP test.
    let execute = |id| {
        Box::pin(worker::execute(
            id,
            &store,
            &pool,
            Some(&encryption),
            &shutdown,
        ))
    };

    let (running, attempt) = send(
        &pool,
        client,
        &endpoint,
        &owner_token,
        room,
        "First synthetic request",
    )
    .await;
    let mut reservation = pool.begin().await.unwrap();
    sqlx::query("UPDATE public.messenger_rooms SET updated_at=clock_timestamp() WHERE id=$1")
        .bind(room)
        .execute(&mut *reservation)
        .await
        .unwrap();
    let (status, page) =
        get_during_write(&pool, reservation, get(client, &activity, &owner_token)).await;
    assert_eq!(status, StatusCode::OK, "{page:?}");
    assert_eq!(page["items"][0]["id"], json!(running));
    provider.hold_next.store(true, Ordering::SeqCst);
    let call = tokio::spawn({
        let pool = pool.clone();
        let store = store.clone();
        let shutdown = shutdown.clone();
        let encryption = encryption.clone();
        async move {
            worker::execute(attempt, &store, &pool, Some(&encryption), &shutdown)
                .await
                .unwrap()
        }
    });
    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            let (status, page) = get(client, &activity, &owner_token).await;
            assert_eq!(status, StatusCode::OK, "{page:?}");
            if page["runtime"]["result"]["result"] == "Unfinished synthetic draft" {
                assert_eq!(
                    page["items"][0]["available_actions"],
                    json!(["pause", "stop", "respond", "restart"])
                );
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("synthetic stream must remain open with one public fragment");
    assert_eq!(
        stop(client, &endpoint, &reader_token, running, 1).await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        stop(client, &endpoint, &other_token, running, 1).await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        stop(
            client,
            &format!("{base}/{other_room}"),
            &owner_token,
            running,
            1
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        stop(client, &endpoint, &owner_token, running, 0).await.0,
        StatusCode::CONFLICT
    );
    let (status, pending) = stop(client, &endpoint, &owner_token, running, 1).await;
    assert_eq!(status, StatusCode::OK, "{pending:?}");
    assert!(matches!(
        pending["status"].as_str(),
        Some("RUNNING" | "CLAIMED")
    ));
    assert_eq!(pending["control_action"], "stop");
    tokio::time::timeout(Duration::from_secs(5), call)
        .await
        .expect("worker must stop without an upstream terminal frame")
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), provider.closed.notified())
        .await
        .expect("provider stream must be released");
    stopped(&pool, running).await;
    check_control_boundary(&pool, attempt, "stopping", "cancelled").await;
    let (status, cancelled) = stop(client, &endpoint, &owner_token, running, 1).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        cancelled,
        json!({"round_id":running,"status":"CANCELLED","control_action":null})
    );
    let (_, page) = get(client, &activity, &owner_token).await;
    assert_eq!(page["items"][0]["status"], "CANCELLED");
    assert_eq!(page["items"][0]["available_actions"], json!(["restart"]));
    assert_eq!(page["runtime"]["result"]["result"], "");
    assert_eq!(page["runtime"]["success"], false);

    let (queued, attempt) = send(
        &pool,
        client,
        &endpoint,
        &owner_token,
        room,
        "A queued request",
    )
    .await;
    assert_eq!(
        stop(client, &endpoint, &owner_token, queued, 1).await.1["status"],
        "CANCELLED"
    );
    assert_eq!(
        store.read(attempt).await.unwrap().status,
        InferenceState::Stopped
    );
    stopped(&pool, queued).await;
    assert_eq!(
        control(client, &endpoint, &reader_token, queued, "restart", 1)
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    let (a, b) = tokio::join!(
        control(client, &endpoint, &owner_token, queued, "restart", 1),
        control(client, &endpoint, &owner_token, queued, "restart", 1)
    );
    assert_eq!(a.0, StatusCode::OK, "{a:?}");
    assert_eq!(a, b);
    let next: Uuid = serde_json::from_value(a.1["round_id"].clone()).unwrap();
    assert_ne!(queued, next);
    let (status, direct) = control(client, &endpoint, &owner_token, next, "respond", 1).await;
    assert_eq!(status, StatusCode::OK, "{direct}");
    assert_eq!(direct["status"], "CLAIMED");
    let (attempt, direct_only): (Uuid, bool) = sqlx::query_as(
        "SELECT a.id,r.response_only FROM conversation_rounds r JOIN conversation_round_attempts a
            ON a.round_id=r.id AND a.attempt_number=r.attempt_count
         WHERE r.id=$1 AND r.source_round_id=$2 AND a.attempt_number=2",
    )
    .bind(next)
    .bind(queued)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(direct_only);
    assert!(
        store.read(attempt).await.unwrap().request["system_prompt"]
            .as_str()
            .unwrap()
            .contains("No tools or actions")
    );
    assert_eq!(
        stop(client, &endpoint, &owner_token, next, 2).await.0,
        StatusCode::OK
    );
    stopped(&pool, next).await;
    assert_eq!(provider.calls.load(Ordering::SeqCst), 1);

    let (unpublished, attempt) = send(
        &pool,
        client,
        &endpoint,
        &owner_token,
        room,
        "A result before delivery",
    )
    .await;
    let claim = store.claim(attempt).await.unwrap().unwrap();
    let request: InferenceRequest = serde_json::from_value(claim.request).unwrap();
    let mut result = AIResult::new(&request);
    result.result = "A finished but unpublished synthetic answer".into();
    store.finish(&claim.lease, &result, false).await.unwrap();
    assert_eq!(
        store.read(attempt).await.unwrap().status,
        InferenceState::Completed
    );
    assert_eq!(
        stop(client, &endpoint, &owner_token, unpublished, 1)
            .await
            .1["status"],
        "CANCELLED"
    );
    assert_eq!(
        execution::project_terminal(&pool, &store, attempt, Some(&encryption))
            .await
            .unwrap(),
        Projection::NoLongerOwned
    );
    stopped(&pool, unpublished).await;

    let (delivered, attempt) = send(
        &pool,
        client,
        &endpoint,
        &owner_token,
        room,
        "A new synthetic turn",
    )
    .await;
    execute(attempt).await.unwrap();
    assert_eq!(
        stop(client, &endpoint, &owner_token, delivered, 1).await.0,
        StatusCode::CONFLICT
    );
    let (_, messages) = get(client, &format!("{endpoint}/messages"), &owner_token).await;
    let replies = messages["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|item| item["direction"] == "outbound")
        .collect::<Vec<_>>();
    assert_eq!(replies.len(), 1);
    assert_eq!(replies[0]["text"], "Only the new reply is delivered");
    let mut db = pool.acquire().await.unwrap();
    let exported = crate::app::inference::inspection::round_calls(&mut db, Some(owner), agent, delivered)
        .await
        .unwrap();
    assert_eq!(exported.len(), 1);
    assert_eq!(exported[0]["response_text"], replies[0]["text"]);
    assert!(exported[0]["prompt"].as_str().unwrap().contains("A new synthetic turn"));
    let foreign = crate::app::inference::inspection::round_calls(&mut db, Some(other), agent, delivered)
        .await
        .unwrap();
    assert!(foreign.is_empty());
    drop(db);

    let (paused, paused_attempt) = send(
        &pool,
        client,
        &endpoint,
        &owner_token,
        room,
        "Pause while the test provider streams",
    )
    .await;
    provider.hold_next.store(true, Ordering::SeqCst);
    let live_pause = tokio::spawn({
        let pool = pool.clone();
        let store = store.clone();
        let shutdown = shutdown.clone();
        let encryption = encryption.clone();
        async move {
            worker::execute(paused_attempt, &store, &pool, Some(&encryption), &shutdown)
                .await
                .unwrap()
        }
    });
    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            let (_, page) = get(client, &activity, &owner_token).await;
            if page["runtime"]["result"]["result"] == "Unfinished synthetic draft" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(
        control(client, &endpoint, &reader_token, paused, "pause", 1)
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    let (status, pending) = control(client, &endpoint, &owner_token, paused, "pause", 1).await;
    assert_eq!(status, StatusCode::OK, "{pending:?}");
    assert_eq!(pending["control_action"], "pause");
    tokio::time::timeout(Duration::from_secs(5), live_pause)
        .await
        .unwrap()
        .unwrap();
    let (_, page) = get(client, &activity, &owner_token).await;
    assert_eq!(page["items"][0]["status"], "PAUSED");
    check_control_boundary(&pool, paused_attempt, "pausing", "paused").await;
    assert_eq!(
        page["items"][0]["available_actions"],
        json!(["resume", "stop", "respond"])
    );
    let inbound = page["items"][0]["message_ids"][0].clone();
    assert_eq!(page["runtime"]["kind"], "finished");
    assert_eq!(page["runtime"]["result"]["result"], "");
    let (status, replay) = control(client, &endpoint, &owner_token, paused, "pause", 1).await;
    assert_eq!(status, StatusCode::OK, "{replay:?}");
    assert_eq!(replay["status"], "PAUSED");
    let (status, resumed) = control(client, &endpoint, &owner_token, paused, "restart", 1).await;
    assert_eq!(status, StatusCode::OK, "{resumed:?}");
    assert_eq!(resumed["round_id"], json!(paused));
    assert_eq!(
        control(client, &endpoint, &owner_token, paused, "resume", 1)
            .await
            .0,
        StatusCode::CONFLICT
    );
    let resumed_attempt: Uuid = sqlx::query_scalar(
        "SELECT id FROM public.conversation_round_attempts WHERE round_id=$1 AND attempt_number=2 AND status='CLAIMED'",
    ).bind(paused).fetch_one(&pool).await.unwrap();
    execute(resumed_attempt).await.unwrap();
    let (_, page) = get(client, &activity, &owner_token).await;
    assert_eq!(page["items"][0]["status"], "SUCCEEDED");
    assert!(
        page["items"][0]["message_ids"]
            .as_array()
            .unwrap()
            .contains(&inbound)
    );
    assert_eq!(page["items"][0]["attempt"], 2);
    let resumed_calls: i64 =
        sqlx::query_scalar("SELECT count(*) FROM public.llm_calls WHERE conversation_round_id=$1")
            .bind(paused)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(resumed_calls, 2);
    let response_id = sqlx::query_scalar::<_, Option<String>>(
        "SELECT upstream_request_id FROM llm_calls WHERE conversation_round_id=$1 AND status='completed'",
    ).bind(paused).fetch_one(&pool).await.unwrap();
    assert_eq!(response_id.as_deref(), Some("chatcmpl_stop_fixture"));

    let backup_model: i32 = sqlx::query_scalar(
        "INSERT INTO public.llms (llm_provider_id,code,llm_name,label)
         SELECT m.llm_provider_id,$2,'chat-fixture-secondary','Fixture secondary'
         FROM public.agents a JOIN public.llm_profiles p ON p.id=a.profile_id
         JOIN public.llms m ON m.id=p.text_low_llm_id WHERE a.id=$1 RETURNING id",
    )
    .bind(agent)
    .bind(format!("chat-control-alternate-{unique}"))
    .fetch_one(&pool)
    .await
    .unwrap();
    let backup_profile: i32 = sqlx::query_scalar(
        "INSERT INTO public.llm_profiles (code,label,created_at,updated_at,text_low_llm_id)
         VALUES($1,'Fixture alternate',clock_timestamp(),clock_timestamp(),$2) RETURNING id",
    )
    .bind(format!("chat-fallback-control-{unique}"))
    .bind(backup_model)
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query("UPDATE public.agents SET fallback_profile_id=$2 WHERE id=$1")
        .bind(agent)
        .bind(backup_profile)
        .execute(&pool)
        .await
        .unwrap();

    let (old, queued_attempt) = send(
        &pool,
        client,
        &endpoint,
        &owner_token,
        room,
        "First unanswered synthetic message",
    )
    .await;
    let (status, queued_pause) = control(client, &endpoint, &owner_token, old, "pause", 1).await;
    assert_eq!(status, StatusCode::OK, "{queued_pause:?}");
    assert_eq!(queued_pause["status"], "PAUSED");
    assert_eq!(
        store.read(queued_attempt).await.unwrap().status,
        InferenceState::Stopped
    );
    let (successor, successor_attempt) = send(
        &pool,
        client,
        &endpoint,
        &owner_token,
        room,
        "Follow-up synthetic message",
    )
    .await;
    assert_ne!(old, successor);
    let linked: (String, Uuid) = sqlx::query_as(
        "SELECT status,resolved_by_round_id FROM public.conversation_rounds WHERE id=$1",
    )
    .bind(old)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(linked, ("SUPERSEDED".into(), successor));
    assert_eq!(
        control(client, &endpoint, &owner_token, old, "resume", 1)
            .await
            .0,
        StatusCode::CONFLICT
    );
    let ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT message_id FROM public.conversation_round_messages WHERE round_id=$1 AND role='input' ORDER BY sequence",
    ).bind(successor).fetch_all(&pool).await.unwrap();
    assert_eq!(ids.len(), 2);
    let frozen: (Value, Value) =
        sqlx::query_as("SELECT request,authority FROM public.llm_inferences WHERE id=$1")
            .bind(successor_attempt)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(frozen.1["conversation_input_ids"], json!(ids));
    assert!(frozen.1.get("conversation_input_id").is_none());
    assert_eq!(frozen.1["profile_fallback"]["llm_id"], backup_model);
    assert!(frozen.0.get("prompt").is_none());
    let input = crate::app::inference::store::hydrate_input(successor_attempt, frozen.0).await.unwrap();
    let prompt = input["prompt"].as_str().unwrap();
    assert!(
        prompt.find("First unanswered synthetic message").unwrap()
            < prompt.find("Follow-up synthetic message").unwrap()
    );
    let merged_request: InferenceRequest = serde_json::from_value(input).unwrap();
    let mut authority: InferenceAuthority = serde_json::from_value(frozen.1).unwrap();
    assert!(
        execution::native_round_source(&pool, successor_attempt, &merged_request, &authority)
            .await
            .is_ok()
    );
    authority.conversation_input_ids.reverse();
    assert!(
        execution::native_round_source(&pool, successor_attempt, &merged_request, &authority)
            .await
            .is_err()
    );
    execute(successor_attempt).await.unwrap();
    let (_, page) = get(client, &activity, &owner_token).await;
    assert_eq!(page["items"][0]["status"], "SUCCEEDED");
    let delivered_links = page["items"][0]["message_ids"].as_array().unwrap();
    assert!(
        ids.into_iter()
            .all(|id| delivered_links.contains(&json!(id)))
    );
    assert_eq!(
        page["runtime"]["result"]["result"],
        "Only the new reply is delivered"
    );
    let calls: Vec<i32> = sqlx::query_scalar(
        "SELECT llm_id FROM public.llm_calls WHERE conversation_round_id=$1 ORDER BY started_at,id",
    )
    .bind(successor)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[1], backup_model);
    assert_eq!(provider.calls.load(Ordering::SeqCst), 6);

    let (draining, draining_attempt) = send(
        &pool,
        client,
        &endpoint,
        &owner_token,
        room,
        "A pause draining its exact provider lease",
    )
    .await;
    let old_claim = store.claim(draining_attempt).await.unwrap().unwrap();
    let (status, pending) = control(client, &endpoint, &owner_token, draining, "pause", 1).await;
    assert_eq!(status, StatusCode::OK, "{pending:?}");
    assert_eq!(pending["control_action"], "pause");
    let messages_path = format!("{endpoint}/messages");
    let mut admitted = Vec::new();
    for index in 0..18 {
        let text = format!("Synthetic drain message {index:02}.");
        let message = json!({"client_message_id":Uuid::new_v4(),"text":text});
        let (status, receipt) =
            post_json(client, &messages_path, &owner_token, message.clone()).await;
        assert_eq!(status, StatusCode::CREATED, "{receipt:?}");
        admitted.push((message, receipt["id"].clone()));
    }
    assert_eq!(
        post_json(client, &messages_path, &owner_token, admitted[3].0.clone())
            .await
            .1["id"],
        admitted[3].1
    );
    let (parked, parked_attempt): (Uuid, Uuid) = sqlx::query_as(
        "SELECT r.id,a.id FROM public.conversation_rounds r
         JOIN public.conversation_round_attempts a ON a.round_id=r.id AND a.status='AWAITING_PAUSE'
         WHERE r.source_round_id=$1 AND r.status='FROZEN' AND r.lease_token IS NULL
           AND NOT EXISTS(SELECT FROM public.llm_inferences i WHERE i.id=a.id)",
    )
    .bind(draining)
    .fetch_one(&pool)
    .await
    .unwrap();
    let pending_ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT l.message_id FROM public.conversation_round_messages l
         JOIN public.messenger_messages m ON m.id=l.message_id
         WHERE l.round_id=$1 AND l.role='input' ORDER BY l.sequence,m.journal_position",
    )
    .bind(parked)
    .fetch_all(&pool)
    .await
    .unwrap();
    let accepted_ids: Vec<Uuid> = admitted
        .iter()
        .map(|(_, id)| serde_json::from_value(id.clone()).unwrap())
        .collect();
    assert_eq!(pending_ids, accepted_ids);
    let additional_calls: i64 =
        sqlx::query_scalar("SELECT count(*) FROM public.llm_calls WHERE conversation_round_id=$1")
            .bind(parked)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(additional_calls, 0);
    assert_eq!(provider.calls.load(Ordering::SeqCst), 6);
    let request: InferenceRequest = serde_json::from_value(old_claim.request).unwrap();
    let mut drained = AIResult::new(&request);
    drained.result = "This result was suppressed by the pause".into();
    store
        .finish(&old_claim.lease, &drained, false)
        .await
        .unwrap();
    assert_eq!(
        execution::project_terminal(&pool, &store, draining_attempt, Some(&encryption))
            .await
            .unwrap(),
        Projection::Recorded
    );
    let successor_link: (String, Uuid) = sqlx::query_as(
        "SELECT status,resolved_by_round_id FROM public.conversation_rounds WHERE id=$1",
    )
    .bind(draining)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(successor_link, ("SUPERSEDED".into(), parked));
    let staged = store.read(parked_attempt).await.unwrap();
    assert_eq!(staged.status, InferenceState::Queued);
    let merged_prompt = staged.request["prompt"].as_str().unwrap();
    let initial_prompt = "A pause draining its exact provider lease";
    let mut previous_offset = merged_prompt.find(initial_prompt).unwrap();
    for (body, _) in &admitted {
        let line = body["text"].as_str().unwrap();
        let offset = merged_prompt.find(line).unwrap();
        assert!(offset > previous_offset && merged_prompt.matches(line).count() == 1);
        previous_offset = offset;
    }
    let full_input_ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT l.message_id FROM public.conversation_round_messages l
         WHERE l.round_id=$1 AND l.role='input' ORDER BY l.sequence",
    )
    .bind(parked)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(&full_input_ids[1..], accepted_ids);
    let frozen_authority: InferenceAuthority =
        sqlx::query_scalar::<_, Value>("SELECT authority FROM public.llm_inferences WHERE id=$1")
            .bind(parked_attempt)
            .fetch_one(&pool)
            .await
            .map(|data| serde_json::from_value(data).unwrap())
            .unwrap();
    assert_eq!(frozen_authority.conversation_input_ids, full_input_ids);
    let parked_request: InferenceRequest = serde_json::from_value(staged.request).unwrap();
    assert!(
        execution::native_round_source(
            &pool,
            parked_attempt,
            &parked_request,
            &frozen_authority
        )
        .await
        .is_ok()
    );
    execute(parked_attempt).await.unwrap();
    let (_, page) = get(client, &activity, &owner_token).await;
    assert_eq!(page["items"][0]["id"], json!(parked));
    assert_eq!(page["items"][0]["status"], "SUCCEEDED");
    assert_eq!(provider.calls.load(Ordering::SeqCst), 7);

    for tampered in [true, false] {
        let (previous, previous_attempt) = send(
            &pool,
            client,
            &endpoint,
            &owner_token,
            room,
            "A previous request under human control",
        )
        .await;
        let old = store.claim(previous_attempt).await.unwrap().unwrap();
        assert_eq!(
            control(client, &endpoint, &owner_token, previous, "pause", 1)
                .await
                .0,
            StatusCode::OK
        );
        let (status, receipt) = post_json(
            client,
            &format!("{endpoint}/messages"),
            &owner_token,
            json!({"client_message_id":Uuid::new_v4(),"text":"Only the newly admitted request"}),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{receipt:?}");
        let (waiting, waiting_attempt): (Uuid, Uuid) = sqlx::query_as(
            "SELECT r.id,a.id FROM public.conversation_rounds r
             JOIN public.conversation_round_attempts a ON a.round_id=r.id
             WHERE r.source_round_id=$1 AND r.status='FROZEN'",
        )
        .bind(previous)
        .fetch_one(&pool)
        .await
        .unwrap();
        if tampered {
            sqlx::query(
                "INSERT INTO public.conversation_round_messages (round_id,message_id,role,sequence)
                 SELECT $2,message_id,'input',2 FROM public.conversation_round_messages
                 WHERE round_id=$1 AND role='input'",
            )
            .bind(previous)
            .bind(waiting)
            .execute(&pool)
            .await
            .unwrap();
        } else {
            assert_eq!(
                stop(client, &endpoint, &owner_token, previous, 1).await.1["control_action"],
                "stop"
            );
            for character in ["é", "ø"] {
                let (status, extra) = post_json(
                    client,
                    &messages_path,
                    &owner_token,
                    json!({"client_message_id":Uuid::new_v4(),"text":character.repeat(9_000)}),
                )
                .await;
                assert_eq!(status, StatusCode::CREATED, "{extra:?}");
            }
        }
        let request: InferenceRequest = serde_json::from_value(old.request).unwrap();
        store
            .finish(&old.lease, &AIResult::new(&request), false)
            .await
            .unwrap();
        execution::project_terminal(&pool, &store, previous_attempt, Some(&encryption))
            .await
            .unwrap();
        let statuses: (String, String) = sqlx::query_as(
            "SELECT r.status,s.status FROM public.conversation_rounds r
             JOIN public.conversation_rounds s ON s.source_round_id=r.id WHERE r.id=$1 AND s.id=$2",
        )
        .bind(previous)
        .bind(waiting)
        .fetch_one(&pool)
        .await
        .unwrap();
        if tampered {
            assert_eq!(statuses, ("PAUSED".into(), "ERROR_RESOLVED".into()));
            assert!(store.read(waiting_attempt).await.is_err());
            assert_eq!(
                stop(client, &endpoint, &owner_token, previous, 1).await.1["status"],
                "CANCELLED"
            );
        } else {
            assert_eq!(statuses, ("CANCELLED".into(), "CLAIMED".into()));
            let request = store.read(waiting_attempt).await.unwrap().request;
            let prompt = request["prompt"].as_str().unwrap();
            assert_eq!(
                prompt,
                [
                    "Only the newly admitted request",
                    &"é".repeat(9_000),
                    &"ø".repeat(9_000)
                ]
                .join("\n\nNew message from the same user:\n")
            );
            let retained: Vec<i32> = sqlx::query_scalar(
                "SELECT char_length(m.text) FROM public.conversation_round_messages l
                 JOIN public.messenger_messages m ON m.id=l.message_id
                 WHERE l.round_id=$1 AND l.role='input' ORDER BY l.sequence",
            )
            .bind(waiting)
            .fetch_all(&pool)
            .await
            .unwrap();
            assert_eq!(
                retained,
                ["Only the newly admitted request".len() as i32, 9_000, 9_000]
            );
            execute(waiting_attempt).await.unwrap();
        }
    }

    let (controlled, run) = send(
        &pool,
        client,
        &endpoint,
        &owner_token,
        room,
        "Control the same queued execution across a manual pause",
    )
    .await;
    Box::pin(check_execution_controls(&state, run, &owner_token, &reader_token)).await;
    let (status, attempts): (String, i32) =
        sqlx::query_as("SELECT status,attempt_count FROM public.conversation_rounds WHERE id=$1")
            .bind(controlled)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!((status.as_str(), attempts), ("CANCELLED", 2));

    // A normal composer post interrupts a live reply without a separate Pause request.
    let (active, active_attempt) =
        send(&pool, client, &endpoint, &owner_token, room, "Draft a short note").await;
    provider.hold_next.store(true, Ordering::SeqCst);
    let interrupt = async {
        loop {
            let (_, page) = get(client, &activity, &owner_token).await;
            if page["runtime"]["result"]["result"] == "Unfinished synthetic draft" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let body = json!({"client_message_id":Uuid::new_v4(),"text":"Use a formal tone",
            "text_format":"composer","expected_deep":false});
        for token in [&reader_token, &other_token] {
            assert_eq!(post_json(client, &messages_path, token, body.clone()).await.0, StatusCode::FORBIDDEN);
        }
        let receipt = post_json(client, &messages_path, &owner_token, body.clone()).await;
        assert_eq!(receipt.0, StatusCode::CREATED, "{:?}", receipt.1);
        assert_eq!(post_json(client, &messages_path, &owner_token, body).await, receipt);
    };
    let (result, ()) = tokio::time::timeout(Duration::from_secs(8), async {
        tokio::join!(execute(active_attempt), interrupt)
    }).await.expect("the new text must interrupt the open provider stream");
    result.unwrap();
    check_control_boundary(&pool, active_attempt, "pausing", "paused").await;
    let next: Uuid = sqlx::query_scalar(
        "SELECT a.id FROM conversation_rounds r JOIN conversation_rounds s ON s.id=r.resolved_by_round_id
         JOIN conversation_round_attempts a ON a.round_id=s.id AND a.attempt_number=s.attempt_count
         WHERE r.id=$1 AND r.status='SUPERSEDED' AND s.status='CLAIMED'
           AND NOT EXISTS (SELECT FROM conversation_round_messages WHERE round_id=r.id AND role='output')",
    ).bind(active).fetch_one(&pool).await.unwrap();
    assert_eq!(store.read(next).await.unwrap().request["prompt"],
        "Draft a short note\n\nNew message from the same user:\nUse a formal tone");

    // Also interrupt the queued successor before it contacts the provider.
    let (last, last_attempt) =
        send(&pool, client, &endpoint, &owner_token, room, "Address the team").await;
    assert_eq!(store.read(next).await.unwrap().status, InferenceState::Stopped);
    assert_eq!(store.read(last_attempt).await.unwrap().request["prompt"],
        "Draft a short note\n\nNew message from the same user:\nUse a formal tone\n\nNew message from the same user:\nAddress the team");
    execute(last_attempt).await.unwrap();
    let (_, page) = get(client, &activity, &owner_token).await;
    assert_eq!(page["items"][0]["id"], json!(last));
    assert_eq!(page["items"][0]["status"], "SUCCEEDED");
    assert_eq!(page["runtime"]["result"]["result"], "Only the new reply is delivered");

    assert_eq!(page["items"][0]["available_actions"], json!(["restart"]));
    let (status, retried) = control(client, &endpoint, &owner_token, last, "restart", 1).await;
    assert_eq!(status, StatusCode::OK, "{retried:?}");
    let fresh: Uuid = serde_json::from_value(retried["round_id"].clone()).unwrap();
    assert_ne!(fresh, last);
    let original: (String, String, Uuid) = sqlx::query_as(
        "SELECT status,delivery_state,resolved_by_round_id FROM conversation_rounds WHERE id=$1",
    ).bind(last).fetch_one(&pool).await.unwrap();
    assert_eq!(original, ("SUCCEEDED".into(), "DELIVERED".into(), fresh));
    // A queued response is superseded using the normal stop protocol.
    let (status, queued_again) = control(client, &endpoint, &owner_token, fresh, "restart", 1).await;
    assert_eq!(status, StatusCode::OK, "{queued_again:?}");
    let again: Uuid = serde_json::from_value(queued_again["round_id"].clone()).unwrap();
    assert_ne!(again, fresh);
    assert_eq!(stop(client, &endpoint, &owner_token, again, 1).await.0, StatusCode::OK);

    // A committed tool must not turn a normal follow-up into a 409 or a replay.
    let (acted, acted_attempt) =
        send(&pool, client, &endpoint, &owner_token, room, "Create the synthetic item").await;
    provider.hold_next.store(true, Ordering::SeqCst);
    let follow_up = async {
        loop {
            let (_, page) = get(client, &activity, &owner_token).await;
            if page["runtime"]["result"]["result"] == "Unfinished synthetic draft" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        sqlx::query("UPDATE conversation_round_attempts SET inference_admission=inference_admission ||
            jsonb_build_object('native_effect',true,'native_directory','synthetic-sealed-receipt')
            WHERE id=$1")
            .bind(acted_attempt).execute(&pool).await.unwrap();
        let body = json!({"client_message_id":Uuid::new_v4(),"text":"Describe the item",
            "text_format":"composer","expected_deep":false});
        let receipt = post_json(client, &messages_path, &owner_token, body.clone()).await;
        assert_eq!(receipt.0, StatusCode::CREATED, "{:?}", receipt.1);
        assert_eq!(post_json(client, &messages_path, &owner_token, body).await, receipt);
    };
    let (result, ()) = tokio::time::timeout(Duration::from_secs(8), async {
        tokio::join!(execute(acted_attempt), follow_up)
    }).await.expect("a new message interrupts the stream after a committed action");
    result.unwrap();
    let replacement: Uuid = sqlx::query_scalar(
        "SELECT a.id FROM conversation_rounds r JOIN conversation_rounds s ON s.source_round_id=r.id
         JOIN conversation_round_attempts a ON a.round_id=s.id AND a.attempt_number=s.attempt_count
         WHERE r.id=$1 AND r.status='SUCCEEDED' AND r.delivery_state='SKIPPED' AND s.status='CLAIMED'
           AND NOT EXISTS (SELECT FROM conversation_round_messages WHERE round_id=r.id
                AND (role='output' OR consumed_at IS NULL))",
    ).bind(acted).fetch_one(&pool).await.unwrap();
    let request = store.read(replacement).await.unwrap().request;
    assert_eq!(request["purpose"], "conversation.text");
    assert_eq!(request["prompt"], "Describe the item");
    assert!(request["history"].to_string().contains("Create the synthetic item"));
    execute(replacement).await.unwrap();
    let (_, page) = get(client, &activity, &owner_token).await;
    assert_eq!(page["runtime"]["result"]["result"], "Only the new reply is delivered");

    // Python-owned attempts retain their authority and are never cancelled here.
    let legacy = Uuid::new_v4();
    let lease = Uuid::new_v4();
    sqlx::query("INSERT INTO public.conversation_rounds (id,room_id,requester_user_id,status,attempt_count,lease_owner,lease_token)
                 VALUES ($1,$2,$3,'RUNNING',1,'python-worker',$4)")
        .bind(legacy).bind(other_room).bind(owner).bind(lease).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO public.conversation_round_attempts (id,round_id,attempt_number,worker_id,lease_token)
                 VALUES (gen_random_uuid(),$1,1,'python-worker',$2)")
        .bind(legacy).bind(lease).execute(&pool).await.unwrap();
    let legacy_endpoint = format!("{base}/{other_room}");
    let (_, legacy_page) = get(client, &format!("{legacy_endpoint}/activity"), &owner_token).await;
    assert_eq!(legacy_page["items"][0]["available_actions"], json!([]));
    assert_eq!(
        stop(client, &legacy_endpoint, &owner_token, legacy, 1)
            .await
            .0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        sqlx::query_as::<_, (String, Uuid, Option<String>)>(
            "SELECT status,lease_token,control_action FROM public.conversation_rounds WHERE id=$1"
        )
        .bind(legacy)
        .fetch_one(&pool)
        .await
        .unwrap(),
        ("RUNNING".into(), lease, None)
    );

    // A grant removed after the first snapshot must not authorize its retry.
    let mut revoke = pool.begin().await.unwrap();
    sqlx::query(
        "DELETE FROM public.role_privileges WHERE role_id=$1
                 AND privilege_id=(SELECT id FROM public.privileges WHERE code='CHAT_ACCESS')",
    )
    .bind(writer)
    .execute(&mut *revoke)
    .await
    .unwrap();
    let messages = format!("{endpoint}/messages");
    let (status, body) =
        get_during_write(&pool, revoke, get(client, &messages, &owner_token)).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body:?}");
    assert_eq!(
        get(client, &messages, &reader_token).await.0,
        StatusCode::OK
    );
    server.abort();
    upstream_work.abort();
}

async fn check_control_boundary(pool: &PgPool, run: Uuid, requested: &str, settled: &str) {
    let unchanged: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM llm_execution_states a
          JOIN llm_execution_states b ON b.attempt_id=a.attempt_id AND b.revision>a.revision
          WHERE a.inference_id=$1 AND a.state=$2 AND b.state=$3 AND a.boundary=b.boundary)",
    )
    .bind(run)
    .bind(requested)
    .bind(settled)
    .fetch_one(pool)
    .await
    .unwrap();
    assert!(unchanged, "An accepted Chat control must fence later output");
    let calls = sqlx::query_as::<_, (String, Option<String>)>(
        "SELECT c.status::text,c.error FROM llm_calls c
         JOIN llm_inference_attempts a ON a.id=c.inference_attempt_id
         WHERE a.inference_id=$1",
    )
    .bind(run)
    .fetch_all(pool)
    .await
    .unwrap();
    let code = crate::app::inference::contracts::InferenceError::Cancelled.code();
    assert_eq!(calls, [("cancelled".into(), Some(code.into()))]);
}

async fn check_execution_controls(state: &AppState, run: Uuid, owner: &str, reader: &str) {
    use crate::app::chat::execution_port::execution::{Context, command, wire};
    use crate::app::chat::execution_port::approval_checks::snapshot;
    use crate::core::user::Actor;

    let headers = axum::http::HeaderMap::new();
    let owner = Actor::authenticate(state, &headers, owner).await.unwrap();
    let reader = Actor::authenticate(state, &headers, reader).await.unwrap();
    let ctx = Context {
        pool: &state.pool,
        actor: &owner,
        key: state.encryption.as_deref(),
    };
    let control = |action: &str, revision: &Value| {
        wire::Command::try_from(json!({
            "version":1,"type":"command","request_id":Uuid::new_v4(),
            "execution_id":run,"expected_revision":revision,"action":action
        }))
        .unwrap()
    };
    let queued = snapshot(&ctx, run).await;
    let pause = control("pause", &queued["revision"]);
    let receipt = command(&ctx, pause.clone()).await.unwrap();
    assert_eq!(command(&ctx, pause.clone()).await.unwrap(), receipt);
    // The same human under a read-only role cannot replay a write receipt.
    let denied = command(&Context { actor: &reader, ..ctx }, pause)
        .await
        .unwrap_err();
    assert_eq!(denied["problem"]["code"], "forbidden");
    let held = snapshot(&ctx, run).await;
    assert_eq!(held["status"]["state"], "paused");
    command(&ctx, control("resume", &held["revision"])).await.unwrap();
    let resumed = snapshot(&ctx, run).await;
    assert_eq!(resumed["status"]["state"], "queued");
    let stale = command(&ctx, control("stop", &held["revision"]))
        .await
        .unwrap_err();
    assert_eq!(stale["problem"]["code"], "stale_revision");
    command(&ctx, control("stop", &resumed["revision"])).await.unwrap();
    assert_eq!(snapshot(&ctx, run).await["status"]["state"], "cancelled");
}


async fn role(pool: &PgPool, label: &str, privileges: &[&str]) -> i32 {
    let role = sqlx::query_scalar("INSERT INTO public.roles (code) VALUES ($1) RETURNING id")
        .bind(label)
        .fetch_one(pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO public.role_privileges (role_id,privilege_id) SELECT $1,id FROM public.privileges WHERE code=ANY($2)")
        .bind(role).bind(privileges).execute(pool).await.unwrap();
    role
}

#[derive(Default)]
struct Provider {
    calls: AtomicUsize,
    hold_next: AtomicBool,
    closed: Notify,
}

struct CloseNotice(Arc<Provider>);
impl Drop for CloseNotice {
    fn drop(&mut self) {
        self.0.closed.notify_one();
    }
}

async fn model(
    State(provider): State<Arc<Provider>>,
    Json(request): Json<Value>,
) -> impl IntoResponse {
    let model = request["model"].as_str().unwrap().to_owned();
    let call = provider.calls.fetch_add(1, Ordering::SeqCst);
    if call == 4 {
        assert_eq!(model, "chat-fixture-model");
        return (
            StatusCode::TOO_MANY_REQUESTS,
            Json(json!({"error":{"message":"Synthetic primary rejection"}})),
        )
            .into_response();
    }
    assert_eq!(
        model,
        if call == 5 {
            "chat-fixture-secondary"
        } else {
            "chat-fixture-model"
        }
    );
    let waits_for_control = provider.hold_next.swap(false, Ordering::SeqCst);
    let stream = async_stream::stream! {
        let _close = CloseNotice(provider);
        let content = if waits_for_control { "Unfinished synthetic draft" } else { "Only the new reply is delivered" };
        let first = json!({"id":"chatcmpl_stop_fixture","object":"chat.completion.chunk","created":1,
            "model":model,"choices":[{"index":0,"delta":{"role":"assistant","content":content},"finish_reason":null}]});
        yield Ok::<_, Infallible>(format!("data: {first}\n\n"));
        if waits_for_control { std::future::pending::<()>().await; }
        let last = json!({"id":"chatcmpl_stop_fixture","object":"chat.completion.chunk","created":1,
            "model":model,"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]});
        yield Ok::<_, Infallible>(format!("data: {last}\n\ndata: [DONE]\n\n"));
    };
    (
        [("content-type", "text/event-stream")],
        Body::from_stream(stream),
    )
        .into_response()
}

async fn send(
    pool: &PgPool,
    client: &reqwest::Client,
    endpoint: &str,
    token: &str,
    room: Uuid,
    text: &str,
) -> (Uuid, Uuid) {
    let request = json!({"client_message_id":Uuid::new_v4(),"text":text});
    let (status, body) = post_json(client, &format!("{endpoint}/messages"), token, request).await;
    assert_eq!(status, StatusCode::CREATED, "{body:?}");
    sqlx::query_as("SELECT r.id,a.id FROM public.conversation_rounds r JOIN public.conversation_round_attempts a
                    ON a.round_id=r.id AND a.attempt_number=r.attempt_count WHERE r.room_id=$1 AND r.status='CLAIMED'")
        .bind(room).fetch_one(pool).await.unwrap()
}

async fn stop(
    client: &reqwest::Client,
    endpoint: &str,
    token: &str,
    round: Uuid,
    attempt: i32,
) -> (StatusCode, Value) {
    control(client, endpoint, token, round, "stop", attempt).await
}

async fn control(
    client: &reqwest::Client,
    endpoint: &str,
    token: &str,
    round: Uuid,
    action: &str,
    attempt: i32,
) -> (StatusCode, Value) {
    post_json(
        client,
        &format!("{endpoint}/activity/{round}/control"),
        token,
        json!({"action":action,"expected_attempt":attempt}),
    )
    .await
}

async fn get(client: &reqwest::Client, path: &str, token: &str) -> (StatusCode, Value) {
    response(client.get(path).bearer_auth(token)).await
}

async fn post_json(
    client: &reqwest::Client,
    path: &str,
    token: &str,
    body: Value,
) -> (StatusCode, Value) {
    response(
        client
            .post(path)
            .bearer_auth(token)
            .header("content-type", "application/json")
            .body(body.to_string()),
    )
    .await
}

async fn response(request: reqwest::RequestBuilder) -> (StatusCode, Value) {
    let reply = request.send().await.unwrap();
    let status = reply.status();
    (
        status,
        serde_json::from_slice(&reply.bytes().await.unwrap()).unwrap(),
    )
}

async fn stopped(pool: &PgPool, round: Uuid) {
    let state: (String, String, bool, bool, String, i64) = sqlx::query_as(
        "SELECT status,delivery_state,lease_token IS NULL,finished_at IS NOT NULL,
                execution_result->>'result',(SELECT count(*) FROM public.conversation_round_messages l
                    WHERE l.round_id=r.id AND l.role='input' AND l.consumed_at IS NOT NULL)
         FROM public.conversation_rounds r WHERE id=$1",
    ).bind(round).fetch_one(pool).await.unwrap();
    assert_eq!(
        state,
        (
            "CANCELLED".into(),
            "SKIPPED".into(),
            true,
            true,
            String::new(),
            1
        )
    );
    assert_eq!(sqlx::query_scalar::<_, i64>("SELECT count(*) FROM public.conversation_round_messages WHERE round_id=$1 AND role='output'")
        .bind(round).fetch_one(pool).await.unwrap(), 0);
}
