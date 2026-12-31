use std::{
    convert::Infallible,
    sync::{Arc, Mutex},
};

use axum::{body::Body, extract::State, routing::post};
use chrono::Utc;
use jsonwebtoken::{EncodingKey, Header, encode};
use sqlx::postgres::PgPoolOptions;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use super::*;
use crate::{
    app::{
        conversation::execution,
        inference::contracts::{AIResult, InferenceRequest},
        inference::{transport::provider_transport, worker},
    },
    core::{
        health,
        crypto::Encryption, params,
    },
};

mod activity_http;
mod deep_fifo_http;
mod deep_steer_http;
mod desktop_http;
mod dictation_http;
mod directory_http;
mod live_topic;
mod process_inputs;
mod gate;
mod draft_http;
pub(in crate::app::chat) use draft_http::session_token;
mod image_http;
mod knowledge_http;
mod profile_fallback_http;

#[test]
fn detects_chat_directives_without_consuming_email_addresses() {
    assert!(contains_directive("Please @PLAN: this work."));
    assert!(contains_directive("  @deep\nSome work"));
    assert!(contains_directive("@work Record the result."));
    assert!(!contains_directive("@task is no longer a work directive."));
    assert!(!contains_directive("Please email prénom@plan.example."));
    assert!(!contains_directive("Send to @planning and @deeply."));
}

#[test]
fn chat_message_accepts_only_the_canonical_work_request_field() {
    let client_message_id = Uuid::new_v4();
    let request = serde_json::from_value::<MessageCreate>(json!({
        "client_message_id": client_message_id,
        "text": "Prépare le rapport synthétique.",
        "work_requested": true
    }))
    .unwrap();
    assert!(request.work().unwrap().requested());
    let extension = serde_json::from_value::<MessageCreate>(json!({
        "client_message_id": client_message_id,
        "text": "Prepare the report.",
        "task_requested": true,
        "future_client_field": [1,2,3]
    }))
    .unwrap();
    // Only the canonical field can request a Work, unknown client fields
    // do not reject an otherwise valid Chat message.
    assert!(!extension.work().unwrap().requested());
}

#[test]
fn chat_normalizes_and_validates_work_reasoning_effort() {
    let mut body = json!({
        "client_message_id": Uuid::new_v4(),
        "text": "Prépare le rapport synthétique."
    });
    for (incoming, expected) in [("minimal", "low"), ("none", "none"), ("max", "max")] {
        body["reasoning_effort_override"] = json!(incoming);
        let request = serde_json::from_value::<MessageCreate>(body.clone()).unwrap();
        let work = request.work().unwrap();
        assert!(work.requested());
        assert_eq!(work.reasoning_effort_override, Some(expected));
    }
    body["reasoning_effort_override"] = json!("extreme");
    let request = serde_json::from_value::<MessageCreate>(body).unwrap();
    assert!(matches!(request.work(), Err(Rejection::Invalid(_))));
}

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL integration database after DbAdmin"]
async fn postgres_chat_text_post_reserves_one_inference_and_journals_its_reply() {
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
    let upstream_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_url = format!("http://{}/v1", upstream_listener.local_addr().unwrap());
    let prompts = Arc::new(Mutex::new(Vec::new()));
    let release_first = Arc::new(Notify::new());
    let upstream = Router::new()
        .route("/v1/chat/completions", post(model))
        .with_state((prompts.clone(), release_first.clone()));
    let upstream_work =
        tokio::spawn(async move { axum::serve(upstream_listener, upstream).await.unwrap() });
    let unique = Uuid::new_v4().simple().to_string();
    let (owner, owner_email) = new_user(&pool, &format!("chat-owner-{unique}")).await;
    let (stranger, stranger_email) = new_user(&pool, &format!("chat-stranger-{unique}")).await;
    let send_role =
        sqlx::query_scalar::<_, i32>("INSERT INTO roles (code) VALUES ($1) RETURNING id")
            .bind(format!("chat-post-send-{unique}"))
            .fetch_one(&pool)
            .await
            .unwrap();
    let unprivileged_role =
        sqlx::query_scalar::<_, i32>("INSERT INTO roles (code) VALUES ($1) RETURNING id")
            .bind(format!("chat-post-read-{unique}"))
            .fetch_one(&pool)
            .await
            .unwrap();
    sqlx::query("INSERT INTO role_privileges (role_id, privilege_id) SELECT $1, id FROM privileges WHERE code IN ('CHAT_MANAGE', 'CHAT_SEND', 'CHAT_ACCESS')")
        .bind(send_role).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO assignments (user_id, role_id, is_default) VALUES ($1, $2, true), ($1, $3, false), ($4, $2, true)")
        .bind(owner).bind(send_role).bind(unprivileged_role).bind(stranger).execute(&pool).await.unwrap();
    let (agent_id, connection_id, service_id) =
        seed_chat_agent(&pool, &unique, owner, &upstream_url).await;
    let client = provider_transport().unwrap();
    let client = client.inner().unwrap();
    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".into());
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let auth_key = params::auth_key(&pool, &encryption).await.unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let rooms = format!("{origin}/api/chat/rooms");
    let shutdown = CancellationToken::new();
    let state = AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: Some(encryption.clone()),
        shutdown: shutdown.clone(),
    };
    let (runtime, runtime_monitor) = health::Runtime::start(shutdown.clone());
    let router = health::routes(pool.clone(), runtime).merge(
        routes()
            .merge(super::super::room_router::routes())
            .merge(super::super::room_list_router::routes())
            .merge(super::super::history_router::routes())
            .merge(super::super::activity_router::routes())
            .with_state(state),
    );
    let worker_handle = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let ready = client
        .get(format!("{origin}/api/health/ready"))
        .send()
        .await
        .unwrap();
    assert_eq!(ready.status(), StatusCode::OK);
    let owner_token = token(owner, &owner_email, send_role, &auth_key);
    let reader = token(owner, &owner_email, unprivileged_role, &auth_key);
    let outsider = token(stranger, &stranger_email, send_role, &auth_key);
    let room_request = json!({
        "agent_id":agent_id,"label":"  Projet synthétique  ","show_last_message":false,
        "topic_id":null,"document_id":null
    });
    for (bearer, status) in [
        (None, StatusCode::UNAUTHORIZED),
        (Some(reader.as_str()), StatusCode::FORBIDDEN),
        (Some(outsider.as_str()), StatusCode::NOT_FOUND),
    ] {
        let response = send(client, &rooms, bearer, &room_request).await;
        assert_eq!(response.0, status, "{:?}", response.1);
    }
    let mut document_room = room_request.clone();
    document_room["document_id"] = json!(Uuid::new_v4());
    let response = send(client, &rooms, Some(&owner_token), &document_room).await;
    assert_eq!(response.0, StatusCode::FORBIDDEN, "{:?}", response.1);
    let topic = Uuid::new_v4();
    sqlx::query("INSERT INTO topics (id, title) VALUES ($1,'Sujet synthétique')")
        .bind(topic)
        .execute(&pool)
        .await
        .unwrap();
    let mut topic_room = room_request.clone();
    topic_room["topic_id"] = json!(topic);
    let response = send(client, &rooms, Some(&owner_token), &topic_room).await;
    assert_eq!(response.0, StatusCode::FORBIDDEN, "{:?}", response.1);
    let (room_count, identity_count): (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM messenger_rooms WHERE connection_id = $1),
                (SELECT count(*) FROM messenger_users WHERE service_id = $2
                    AND (agent_id = $3 OR galaris_user_id IN ($4, $5)))",
    )
    .bind(connection_id)
    .bind(service_id)
    .bind(agent_id)
    .bind(owner)
    .bind(stranger)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((room_count, identity_count), (0, 0));

    let (status, created) = send(client, &rooms, Some(&owner_token), &room_request).await;
    assert_eq!(status, StatusCode::CREATED, "{created:?}");
    let room: Uuid = serde_json::from_value(created["id"].clone()).unwrap();
    assert_eq!(
        created["external_id"],
        format!("chat:direct:{agent_id}:{owner}:{room}")
    );
    assert_eq!(created["label"], "Projet synthétique");
    assert_eq!(created["agent_id"], agent_id);
    assert_eq!(created["connection_id"], connection_id);
    assert_eq!(created["kind"], "direct");
    assert_eq!(created["conversation_type"], "text");
    assert_eq!(created["writable"], true);
    assert_eq!(created["role"], "owner");
    assert_eq!(created["show_last_message"], false);
    assert!(created["last_message"].is_null());
    let members = created["members"].as_array().unwrap();
    assert_eq!(members.len(), 2);
    let owner_member = members
        .iter()
        .find(|member| member["role"] == "owner")
        .unwrap();
    assert_eq!(owner_member["external_id"], format!("user:{owner}"));
    assert_eq!(owner_member["is_ai"], false);
    let sender: Uuid = serde_json::from_value(owner_member["id"].clone()).unwrap();
    let agent_member = members
        .iter()
        .find(|member| member["role"] == "member")
        .unwrap();
    assert_eq!(agent_member["external_id"], format!("agent:{agent_id}"));
    assert_eq!(agent_member["is_ai"], true);
    let denied =
        json!({"client_message_id":Uuid::new_v4(),"text":"Classified message","topic_id":topic});
    assert_eq!(
        send(
            client,
            &format!("{rooms}/{room}/messages"),
            Some(&owner_token),
            &denied
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );

    sqlx::query(
        "INSERT INTO role_privileges (role_id, privilege_id)
         SELECT $1, id FROM privileges WHERE code = 'TOPIC_EDIT'",
    )
    .bind(send_role)
    .execute(&pool)
    .await
    .unwrap();
    topic_room
        .as_object_mut()
        .unwrap()
        .remove("show_last_message");
    let (status, labeled) = send(client, &rooms, Some(&owner_token), &topic_room).await;
    assert_eq!(status, StatusCode::CREATED, "{labeled:?}");
    assert_eq!(labeled["label"], "Projet synthétique (2)");
    assert_eq!(labeled["topic_id"], json!(topic));
    assert_eq!(labeled["show_last_message"], true);
    assert_ne!(labeled["id"], created["id"]);
    let reused_members = labeled["members"].as_array().unwrap();
    assert_eq!(reused_members.len(), 2);
    for member in members {
        assert!(
            reused_members
                .iter()
                .any(|reused| reused["id"] == member["id"] && reused["role"] == member["role"])
        );
    }
    assert!(prompts.lock().unwrap().is_empty());

    let endpoint = format!("{rooms}/{room}/messages");
    let response = client
        .get(&endpoint)
        .bearer_auth(&owner_token)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let history: Value = serde_json::from_slice(&response.bytes().await.unwrap()).unwrap();
    assert_eq!(history["items"], json!([]));
    assert_eq!(history["total"], 0);
    let client_id = Uuid::new_v4();
    let original = json!({"client_message_id": client_id, "text": " Sample greeting. ", "text_format": "composer", "expected_deep": false});
    let (status, _) = send(&client, &endpoint, None, &original).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = send(&client, &endpoint, Some(&reader), &original).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = send(&client, &endpoint, Some(&outsider), &original).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    // Membership alone is insufficient if the active role has no current
    // dialogue authority for the room agent.
    sqlx::query("UPDATE messenger_users SET galaris_user_id=NULL WHERE id=$1")
        .bind(sender)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE agents SET user_id = $1 WHERE id = $2")
        .bind(stranger)
        .bind(agent_id)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        send(&client, &endpoint, Some(&owner_token), &original)
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        sqlx::query_scalar::<_, Option<i32>>("SELECT galaris_user_id FROM messenger_users WHERE id=$1")
            .bind(sender).fetch_one(&pool).await.unwrap(),
        None
    );
    sqlx::query("UPDATE messenger_users SET galaris_user_id=$2 WHERE id=$1")
        .bind(sender).bind(owner).execute(&pool).await.unwrap();
    sqlx::query("UPDATE agents SET user_id = $1 WHERE id = $2")
        .bind(owner)
        .bind(agent_id)
        .execute(&pool)
        .await
        .unwrap();
    let invalid_mode =
        json!({"client_message_id":client_id, "text":"Bonjour", "expected_deep":true});
    let (status, body) = send(&client, &endpoint, Some(&owner_token), &invalid_mode).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["detail"]["code"], "chat_mode_changed");
    let inaccessible = json!({"client_message_id":client_id, "text":"Bonjour", "reply_to_message_id":Uuid::new_v4()});
    assert_eq!(
        send(&client, &endpoint, Some(&owner_token), &inaccessible)
            .await
            .0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM messenger_messages WHERE messenger_room_id = $1"
        )
        .bind(room)
        .fetch_one(&pool)
        .await
        .unwrap(),
        0
    );
    // Historical internal addresses may have their own card, distinct from
    // the account card. Neither should receive this private conversation.
    let cards = [Uuid::new_v4(), Uuid::new_v4()];
    for (card, channel) in [(cards[0], false), (cards[1], true)] {
        sqlx::query(
            "WITH item AS (
                INSERT INTO memory_items(id,owner_agent_id,resource_id,content_hash,
                    source_managed,managed_source_kind,managed_source_ref,read_only)
                VALUES ($1,$2,$1::uuid::text,repeat('a',64),true,'messenger_contact',$1::uuid::text,true)
                RETURNING id)
             INSERT INTO memory_contact_identities
                (id,owner_agent_id,contact_item_id,identity_kind,namespace,external_id,galaris_user_id)
             SELECT gen_random_uuid(),$2,id,
                CASE WHEN $4 THEN 'messenger' ELSE 'galaris_user' END,
                CASE WHEN $4 THEN 'internal' ELSE 'galaris' END,
                CASE WHEN $4 THEN 'user:' ELSE '' END || $3::integer::text,
                CASE WHEN NOT $4 THEN $3 END FROM item",
        )
        .bind(card).bind(agent_id).bind(owner).bind(channel)
        .execute(&pool).await.unwrap();
    }
    let drafts = draft_http::prepare(
        &pool,
        &client,
        draft_http::Fixture {
            endpoint: &endpoint,
            owner,
            owner_email: &owner_email,
            role: send_role,
            auth_key: &auth_key,
            legacy: &owner_token,
            reader: &reader,
            outsider: &outsider,
            client_id,
            connection_id,
        },
    )
    .await;
    let mut draft = original.clone();
    // Sending a task reference does not require Project privileges or grant read access.
    draft["object_uri"] = json!("galaris://task/2147483647");
    draft["context_text"] = json!("Selected excerpt.");
    let document = Uuid::new_v4();
    let repository = Uuid::new_v4();
    draft["displayed_document_id"] = json!(document);
    draft["document_editor"] = json!(true);
    draft["document_focus"] = json!({"quote":"Quoted selection"});
    draft["process_editor_context"] = json!({"code":"demo-process"});
    draft["displayed_repository_id"] = json!(repository);
    draft["project_task_id"] = json!(123);
    draft["draft_revision"] = json!(drafts.sent_revision);
    draft["draft_file_keys"] = json!([]);
    draft["topic_id"] = json!(topic);
    draft["text"] = json!(" @topic Sample greeting. ");
    draft["text_format"] = json!("composer_with_topic");
    let desktop = desktop_http::Tab::open(client, &origin, &drafts.primary, &owner_token, &reader).await;
    let (first, replay) = tokio::join!(
        desktop.send(&endpoint, &draft),
        desktop.send(&endpoint, &draft)
    );
    assert_eq!(first.0, StatusCode::CREATED, "{:?}", first.1);
    assert_eq!(replay, first);
    let receipt = first.1;
    assert_eq!(receipt["external_id"], json!(client_id));
    assert_eq!(receipt["room_id"], json!(room));
    assert_eq!(receipt["topic_id"], json!(topic));
    assert_eq!(receipt["topic_overridden"], true);
    let mut unclassified = draft.clone();
    unclassified["topic_id"] = Value::Null;
    assert_eq!(
        desktop.send(&endpoint, &unclassified).await.0,
        StatusCode::CONFLICT
    );
    let mut changed_focus = draft.clone();
    changed_focus["document_focus"] = json!({"quote":"Different selection"});
    assert_eq!(
        desktop.send(&endpoint, &changed_focus).await.0,
        StatusCode::CONFLICT
    );
    assert_eq!(receipt["sender"]["id"], json!(sender));
    assert_eq!(receipt["status"], "admitted");
    assert_eq!(receipt["text"], "Sample greeting.");
    assert_eq!(receipt["is_mine"], true);
    drafts.assert_newer_present(&client).await;
    let mut conflict = original.clone();
    conflict["text"] = json!("A different message.");
    assert_eq!(
        send(&client, &endpoint, Some(&owner_token), &conflict)
            .await
            .0,
        StatusCode::CONFLICT
    );
    let (round, attempt) = queued(&pool, room).await;
    assert_eq!(
        sqlx::query_scalar::<_, Option<Uuid>>(
            "SELECT topic_id FROM conversation_rounds WHERE id=$1"
        )
        .bind(round)
        .fetch_one(&pool)
        .await
        .unwrap(),
        Some(topic)
    );
    Box::pin(desktop.exercise(&pool, &encryption, room, round, &receipt, &drafts.another_browser)).await;
    let activity =
        activity_http::Journey::new(&endpoint, &owner_token, round, receipt["id"].clone());
    activity.check_queued(&client, &reader, &outsider).await;
    let mut call = {
        let pool = pool.clone();
        let encryption = encryption.clone();
        let shutdown = shutdown.clone();
        tokio::spawn(async move {
            worker::execute(
                attempt,
                &InferenceStore::new(pool.clone()),
                &pool,
                Some(&encryption),
                &shutdown,
            )
            .await
            .unwrap();
        })
    };
    let sequence = tokio::select! {
        sequence = activity.check_partial(&client) => sequence,
        result = &mut call => panic!("Worker stopped before the provider was released {result:?}"),
    };
    // The requester can see the draft, but the public inference cursor must
    // never replay text derived from the inherited skill catalogue.
    let active_attempt: Uuid = sqlx::query_scalar(
        "SELECT a.id FROM llm_inference_attempts a JOIN llm_inferences i
         ON i.id=a.inference_id AND i.generation=a.number
         JOIN conversation_round_attempts c ON c.id=i.id
         WHERE i.id=$1 AND c.inference_admission ? 'native_directory'",
    ).bind(attempt).fetch_one(&pool).await.unwrap();
    assert_eq!(crate::app::inference::store::stream::highwater(attempt, active_attempt).await.unwrap(), 0);
    release_first.notify_one();
    call.await.unwrap();
    let (reply_id, reply_remote, reply_text): (Uuid, String, String) = sqlx::query_as(
        "SELECT m.id, m.remote_message_id, m.text FROM messenger_messages m
         JOIN conversation_round_messages r ON r.message_id = m.id AND r.role = 'output'
         JOIN conversation_rounds c ON c.id = r.round_id AND c.status = 'SUCCEEDED'
         WHERE c.id = $1 AND m.messenger_room_id = $2 AND m.connection_id = $3 AND m.service_id = $4",
    ).bind(round).bind(room).bind(connection_id).bind(service_id).fetch_one(&pool).await.unwrap();
    assert_eq!(reply_text, "Réponse synthétique");
    let isolated: bool = sqlx::query_scalar(
        "SELECT r.contact_memory_item_id IS NULL
            AND NOT EXISTS (SELECT FROM messenger_messages m WHERE m.messenger_room_id=r.room_id
                            AND m.contact_memory_item_id IS NOT NULL)
            AND (SELECT count(DISTINCT contact_item_id) FROM memory_contact_identities
                 WHERE owner_agent_id=$2 AND contact_item_id=ANY($3))=2
         FROM conversation_rounds r WHERE r.id=$1",
    ).bind(round).bind(agent_id).bind(&cards[..]).fetch_one(&pool).await.unwrap();
    assert!(isolated);
    activity.check_finished(&client, sequence, reply_id).await;
    assert_eq!(prompts.lock().unwrap().len(), 1);
    // The remaining scenarios exercise the tool-free transcript.
    crate::app::skill::disable_shared_for_test(&pool, agent_id)
        .await
        .unwrap();
    // A single, unambiguous card is not a reason to attach a Chat either.
    sqlx::query("DELETE FROM memory_contact_identities WHERE contact_item_id=$1")
        .bind(cards[1]).execute(&pool).await.unwrap();
    let followup = json!({"client_message_id":drafts.followup_id,"text":"Précise.","reply_to_message_id":reply_id,
        "draft_revision": drafts.followup_revision, "draft_file_keys": []});
    let (status, receipt) = send(&client, &endpoint, Some(&drafts.primary), &followup).await;
    assert_eq!(status, StatusCode::CREATED, "{receipt:?}");
    assert_eq!(receipt["reply_to"], reply_remote);
    assert!(sqlx::query_scalar::<_, bool>(
        "SELECT contact_memory_item_id IS NULL FROM messenger_messages WHERE id=$1",
    ).bind(serde_json::from_value::<Uuid>(receipt["id"].clone()).unwrap())
     .fetch_one(&pool).await.unwrap());
    drafts.assert_cleared(&client).await;
    let (_, second) = queued(&pool, room).await;
    worker::execute(
        second,
        &InferenceStore::new(pool.clone()),
        &pool,
        Some(&encryption),
        &shutdown,
    )
    .await
    .unwrap();
    super::super::history_router::tests::assert_history(
        &pool,
        &client,
        &endpoint,
        &owner_token,
        &reader,
        &outsider,
        stranger,
        original["text"].as_str().unwrap(),
    )
    .await;
    super::super::room_list_router::tests::assert_listing(
        &pool,
        &client,
        &rooms,
        &owner_token,
        &reader,
        &outsider,
        room,
        serde_json::from_value(labeled["id"].clone()).unwrap(),
        sender,
        agent_id,
        owner,
        stranger,
    )
    .await;
    {
        let requests = prompts.lock().unwrap();
        assert_eq!(requests.len(), 2);
        let first = requests[0]["messages"].as_array().unwrap();
        let next = requests[1]["messages"].as_array().unwrap();
        let prompt = first.last().unwrap()["content"].as_str().unwrap();
        assert!(prompt.starts_with(
            "Sample greeting.\n\n[Current object: galaris://task/2147483647]\n\nSelected excerpt."
        ));
        assert!(prompt.contains("galaris://task/123"));
        assert!(prompt.contains(&format!("document://{document}")));
        assert!(prompt.contains(&format!("galaris://code/{repository}")));
        assert!(prompt.contains("Quoted selection") && prompt.contains("demo-process"));
        assert!(
            next.last().unwrap()["content"]
                .as_str()
                .unwrap()
                .contains("Précise.")
        );
        assert!(
            next.iter().any(|message| message["role"] == "assistant"
                && message["content"].as_str().is_some_and(|text|
                    text.starts_with('[') && text.contains(&format!("agent:{agent_id}"))
                    && text.ends_with(" | AI] Réponse synthétique")))
        );
    }
    let standard_model = seed_deep_model(&pool, agent_id, &upstream_url, &encryption).await;
    let enable = json!({"client_message_id":Uuid::new_v4(),"text":"@DeEp", "text_format":"composer", "expected_deep":false});
    // A translated provider is admissible only while the connection is active.
    sqlx::query("UPDATE llm_providers p SET is_active=false FROM llms m WHERE m.id=$1 AND p.id=m.llm_provider_id")
        .bind(standard_model).execute(&pool).await.unwrap();
    assert_eq!(
        send(&client, &endpoint, Some(&owner_token), &enable).await.0,
        StatusCode::CONFLICT
    );
    sqlx::query("UPDATE llm_providers p SET is_active=true, catalog_code='anthropic-api' FROM llms m WHERE m.id=$1 AND p.id=m.llm_provider_id")
        .bind(standard_model).execute(&pool).await.unwrap();
    let enabled = send(&client, &endpoint, Some(&owner_token), &enable).await;
    assert_eq!(enabled.0, StatusCode::CREATED, "{:?}", enabled.1);
    assert_eq!(
        send(&client, &endpoint, Some(&owner_token), &enable).await,
        enabled
    );
    let (state, session): (String, Option<Uuid>) = sqlx::query_as(
        "SELECT d.state, d.session_id FROM deep_submissions d JOIN messenger_messages m ON m.id = d.message_id
         WHERE m.messenger_room_id = $1 AND m.remote_message_id = $2",
    ).bind(room).bind(enable["client_message_id"].as_str().unwrap()).fetch_one(&pool).await.unwrap();
    assert_eq!((state.as_str(), session), ("toggle", None));
    let outdated =
        json!({"client_message_id":Uuid::new_v4(),"text":"Bonjour", "expected_deep":false});
    assert_eq!(
        send(&client, &endpoint, Some(&owner_token), &outdated)
            .await
            .1["detail"]["deep_enabled"],
        true
    );
    let legacy_target = json!({
        "provider_code":"internal", "target_ref":format!("agent:{agent_id}:driver:internal"),
        "revision":"", "transport":"embedded", "ready":true, "descriptor":null,
        "capabilities":{"execution":["semantic_events","taskless_runs","local_interrupt",
            "structured_tool_events","checkpoints","streaming","normalized_usage","cancellation"],
            "management":[],"unavailable":{}}, "metadata":{},
    });
    let incompatible = seed_legacy_deep(&pool, room, agent_id, owner, &legacy_target).await;
    let item = json!({"client_message_id":Uuid::new_v4(),"text":"@deep Compare les résultats.", "text_format":"composer"});
    let opaque = encryption.encrypt("[]");
    sqlx::query("UPDATE public.deep_sessions SET native_history=$2 WHERE id=$1")
        .bind(incompatible)
        .bind(&opaque)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        send(&client, &endpoint, Some(&owner_token), &item).await.0,
        StatusCode::CONFLICT
    );
    let preserved: (Value, String) = sqlx::query_as(
        "UPDATE public.deep_sessions SET closed_at=clock_timestamp()
         WHERE id=$1 AND closed_at IS NULL RETURNING target,native_history",
    )
    .bind(incompatible)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(preserved, (legacy_target.clone(), opaque));
    // A compatible historical session with only canonical messages can
    // continue in place. Never transfer an opaque transcript across drivers.
    let mut compatible = legacy_target;
    compatible["provider_code"] = json!("claude_embedded");
    compatible["target_ref"] = json!(format!("agent:{agent_id}:driver:claude_embedded"));
    let legacy_session = seed_legacy_deep(&pool, room, agent_id, owner, &compatible).await;
    let foreign_input = Uuid::new_v4();
    sqlx::query(
        "WITH foreign_input AS (
            INSERT INTO public.messenger_messages
              (id,connection_id,messenger_room_id,platform,remote_message_id,direction,status,requester_user_id,text)
            VALUES($1,$2,$3,'internal',$1::uuid::text,'inbound','admitted',$4,'Texte hors du périmètre historique.')
            RETURNING id
         )
         INSERT INTO public.deep_submissions (id,session_id,message_id,state,last_sequence)
         SELECT gen_random_uuid(),$5,id,'completed',0 FROM foreign_input",
    )
    .bind(foreign_input)
    .bind(connection_id)
    .bind(room)
    .bind(stranger)
    .bind(legacy_session)
    .execute(&pool)
    .await
    .unwrap();
    let admitted = send(&client, &endpoint, Some(&owner_token), &item).await;
    assert_eq!(admitted.0, StatusCode::CREATED, "{:?}", admitted.1);
    assert_eq!(admitted.1["text"], "@deep Compare les résultats.");
    let (deep_id, _, state, model_id) = deep_status(&pool, room, &item).await;
    assert_eq!((state.as_str(), model_id), ("running", standard_model));
    let deep_id = deep_id.unwrap();
    let adopted: (Uuid, bool) = sqlx::query_as(
        "SELECT s.id,s.target#>'{metadata,rust_native_text}'='true'::jsonb
           FROM public.deep_sessions s JOIN public.deep_submissions d ON d.session_id=s.id
          WHERE d.lease_token=$1 AND s.closed_at IS NULL",
    )
    .bind(deep_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(adopted, (legacy_session, true));
    let store = InferenceStore::new(pool.clone());
    assert!(store.pending_scheduled("native-claude-deep").await.unwrap().contains(&deep_id));
    let claim = store.claim(deep_id).await.unwrap().unwrap();
    let request: InferenceRequest = serde_json::from_value(claim.request).unwrap();
    assert_eq!(request.llm_id, standard_model);
    assert_eq!(request.prompt, "Compare les résultats.");
    assert!(request.system_prompt.contains("## Turn context\n\ndatetime="));
    assert!(request.system_prompt.contains("continuity=ongoing text chat with prior messages"));
    let history = json!(request.history);
    assert_eq!(history.as_array().unwrap().len(), 2);
    assert_eq!(history[0]["role"], "user");
    assert_eq!(history[1]["role"], "assistant");
    assert!(request.history[0].content.ends_with(" | human] Question historique."));
    assert!(request.history[1].content.ends_with(" | AI] Réponse historique."));
    // Substitute the external model at the same queue boundary as the
    // steering journey. Replay the terminal projection after the first commit.
    let mut answer = AIResult::new(&request);
    answer.result = "Synthetic comparison".into();
    store.finish(&claim.lease, &answer, false).await.unwrap();
    for _ in 0..2 {
        execution::project_terminal(&pool, &store, deep_id, Some(&encryption))
            .await
            .unwrap();
    }
    let (_, reply, state, _) = deep_status(&pool, room, &item).await;
    assert_eq!(state, "completed");
    let anchor: String = sqlx::query_scalar("SELECT reply_to FROM messenger_messages WHERE id=$1")
        .bind(reply.unwrap())
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(anchor, item["client_message_id"].as_str().unwrap());
    let replies: Vec<String> = sqlx::query_scalar(
        "SELECT text FROM public.messenger_messages
         WHERE messenger_room_id=$1 AND direction='outbound' AND reply_to=$2",
    )
    .bind(room).bind(anchor).fetch_all(&pool).await.unwrap();
    assert_eq!(replies, [answer.result]);
    let another_browser_revision = drafts
        .assert_autosave_cannot_restore_sent_message(&client, &endpoint, 0, true)
        .await;
    assert!(
        !sqlx::query_scalar::<_, bool>("SELECT enabled FROM deep_room_modes WHERE room_id=$1")
            .bind(room)
            .fetch_one(&pool)
            .await
            .unwrap()
    );

    // A Claude assignment reserves an operation for its manual queue; this
    // HTTP process returns no provider output and the Rig queue cannot run it.
    sqlx::query("UPDATE agents SET agent_driver='claude_embedded' WHERE id=$1")
        .bind(agent_id)
        .execute(&pool)
        .await
        .unwrap();
    let claude = json!({"client_message_id":Uuid::new_v4(),"text":"@deep Réponds avec Claude.", "expected_deep":true});
    let queued = send(&client, &endpoint, Some(&owner_token), &claude).await;
    assert_eq!(queued.0, StatusCode::CREATED, "{:?}", queued.1);
    let (claude_id, reply, state, model_id) = deep_status(&pool, room, &claude).await;
    let claude_id = claude_id.unwrap();
    assert_eq!(
        (reply, state.as_str(), model_id),
        (None, "running", standard_model)
    );
    let pending = store.read(claude_id).await.unwrap();
    assert_eq!(
        pending.status,
        crate::app::inference::store::InferenceState::Queued
    );
    assert!(
        !store
            .pending()
            .await
            .unwrap()
            .iter()
            .any(|entry| entry.id == claude_id)
    );
    assert!(
        store
            .pending_scheduled("native-claude-deep")
            .await
            .unwrap()
            .contains(&claude_id)
    );
    assert_eq!(prompts.lock().unwrap().len(), 2);
    let queued_claim = store.claim(claude_id).await.unwrap().unwrap();
    let request: InferenceRequest = serde_json::from_value(queued_claim.request).unwrap();
    let mut result = AIResult::new(&request);
    result.fail(InferenceError::Cancelled);
    store
        .finish(&queued_claim.lease, &result, true)
        .await
        .unwrap();
    execution::project_terminal(&pool, &store, claude_id, Some(&encryption))
        .await
        .unwrap();
    sqlx::query("UPDATE llm_providers p SET catalog_code = NULL FROM llms m WHERE m.id = $1 AND p.id = m.llm_provider_id")
        .bind(standard_model).execute(&pool).await.unwrap();
    drafts
        .assert_autosave_cannot_restore_sent_message(
            &client,
            &endpoint,
            another_browser_revision,
            false,
        )
        .await;
    shutdown.cancel();
    runtime_monitor.await.unwrap();
    worker_handle.abort();
    upstream_work.abort();
}

pub(in crate::app::chat) async fn new_user(pool: &PgPool, label: &str) -> (i32, String) {
    let email = format!("{label}@example.invalid");
    let id = sqlx::query_scalar("INSERT INTO users (email, hashed_password, is_active, language) VALUES ($1,'synthetic',true,'fr') RETURNING id")
        .bind(&email).fetch_one(pool).await.unwrap();
    (id, email)
}

pub(in crate::app::chat) fn token(user: i32, email: &str, role: i32, key: &str) -> String {
    encode(
        &Header::default(),
        &json!({"sub":email,"user_id":user,"role_id":role,"exp":Utc::now().timestamp()+120}),
        &EncodingKey::from_secret(key.as_bytes()).expect("valid test signing key"),
    )
    .unwrap()
}

async fn send(
    client: &reqwest::Client,
    endpoint: &str,
    bearer: Option<&str>,
    body: &Value,
) -> (StatusCode, Value) {
    let request = client
        .post(endpoint)
        .header("content-type", "application/json");
    let request = if let Some(bearer) = bearer {
        request.bearer_auth(bearer)
    } else {
        request
    };
    let response = request.body(body.to_string()).send().await.unwrap();
    let status = response.status();
    let body = response.bytes().await.unwrap();
    (status, serde_json::from_slice(&body).unwrap())
}

pub(in crate::app::chat) async fn create_room(
    pool: &PgPool,
    room: Uuid,
    user: i32,
    base_url: &str,
) -> (i32, i32, i32, Uuid) {
    let unique = room.simple().to_string();
    let (agent, connection, service) = seed_chat_agent(pool, &unique, user, base_url).await;
    // A user keeps the same Chat identity across rooms.
    let sender: Uuid = sqlx::query_scalar(
        "INSERT INTO messenger_users (id,service_id,galaris_user_id,external_id,display_name)
         VALUES (gen_random_uuid(),$1,$2,$3,'Fixture User')
         ON CONFLICT (service_id,external_id) DO UPDATE SET display_name=EXCLUDED.display_name
         WHERE messenger_users.galaris_user_id=EXCLUDED.galaris_user_id RETURNING id",
    )
    .bind(service)
    .bind(user)
    .bind(format!("user:{user}"))
    .fetch_one(pool)
    .await
    .unwrap();
    let agent_identity = Uuid::new_v4();
    sqlx::query("INSERT INTO messenger_users (id,service_id,agent_id,external_id,display_name,is_ai) VALUES ($1,$2,$3,$4,'Fixture Assistant',true)")
        .bind(agent_identity).bind(service).bind(agent).bind(format!("agent:{agent}")).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO messenger_rooms(id,connection_id,external_id,label,kind,conversation_type) VALUES($1,$2,$3,'Fixture','direct','text')")
        .bind(room).bind(connection).bind(room.to_string()).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO messenger_room_users (room_id,user_id,role) VALUES($1,$2,'owner'),($1,$3,'member')")
        .bind(room).bind(sender).bind(agent_identity).execute(pool).await.unwrap();
    (agent, connection, service, sender)
}

async fn seed_chat_agent(
    pool: &PgPool,
    unique: &str,
    user: i32,
    base_url: &str,
) -> (i32, i32, i32) {
    let title: i32 = sqlx::query_scalar(
        "INSERT INTO titles (label, gender) VALUES ('Fixture', 'N') RETURNING id",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    let provider: i32 = sqlx::query_scalar(
        "INSERT INTO llm_providers (name, base_url) VALUES ($1, $2) RETURNING id",
    )
    .bind(format!("Chat fixture {unique}"))
    .bind(base_url)
    .fetch_one(pool)
    .await
    .unwrap();
    let llm: i32 = sqlx::query_scalar("INSERT INTO llms (llm_provider_id, code, llm_name, label) VALUES ($1, $2, 'chat-fixture-model', 'Fixture') RETURNING id")
        .bind(provider).bind(format!("chat-llm-{unique}")).fetch_one(pool).await.unwrap();
    let profile: i32 = sqlx::query_scalar("INSERT INTO llm_profiles (code, label, created_at, updated_at, text_low_llm_id) VALUES ($1,'Fixture',now(),now(),$2) RETURNING id")
        .bind(format!("chat-profile-{unique}")).bind(llm).fetch_one(pool).await.unwrap();
    let agent: i32 = sqlx::query_scalar("INSERT INTO agents (user_id,title_id,first_name,last_name,code,profile_id) VALUES ($1,$2,'Fixture','Assistant',$3,$4) RETURNING id")
        .bind(user).bind(title).bind(format!("chat-agent-{unique}")).bind(profile).fetch_one(pool).await.unwrap();
    sqlx::query("INSERT INTO services (code,label,description,connection_schema) VALUES ('chat','Chat','','{}') ON CONFLICT (code) DO NOTHING")
        .execute(pool).await.unwrap();
    let service: i32 = sqlx::query_scalar("SELECT id FROM services WHERE code = 'chat'")
        .fetch_one(pool)
        .await
        .unwrap();
    let connection: i32 = sqlx::query_scalar(
        "INSERT INTO connections (service_id,agent_id,active) VALUES ($1,$2,true) RETURNING id",
    )
    .bind(service)
    .bind(agent)
    .fetch_one(pool)
    .await
    .unwrap();
    (agent, connection, service)
}

// Wait for the competing statement to reach our lock, without depending
// on a scheduling delay. Callers also poll the statement for early errors.
pub(in crate::app::chat) async fn wait_for_lock(
    db: &mut sqlx::PgConnection,
    pid: i32,
) -> Result<(), sqlx::Error> {
    loop {
        let blocked: bool = sqlx::query_scalar("SELECT pg_backend_pid()=ANY(pg_blocking_pids($1))")
            .bind(pid)
            .fetch_one(&mut *db)
            .await?;
        if blocked {
            return Ok(());
        }
    }
}

async fn queued(pool: &PgPool, room: Uuid) -> (Uuid, Uuid) {
    sqlx::query_as("SELECT a.round_id,a.id FROM conversation_round_attempts a JOIN conversation_rounds r ON r.id = a.round_id WHERE r.room_id = $1 AND r.status = 'CLAIMED'")
        .bind(room).fetch_one(pool).await.unwrap()
}

async fn seed_deep_model(
    pool: &PgPool,
    agent: i32,
    base_url: &str,
    encryption: &Encryption,
) -> i32 {
    let provider: i32 = sqlx::query_scalar(
        "INSERT INTO llm_providers (name, base_url, api_key) VALUES($1,$2,$3) RETURNING id",
    )
    .bind(format!("Deep fixture agent {agent}"))
    .bind(base_url)
    .bind(encryption.encrypt("synthetic-fixture-token"))
    .fetch_one(pool)
    .await
    .unwrap();
    let model: i32 = sqlx::query_scalar(
        "INSERT INTO llms (llm_provider_id,code,llm_name,label) VALUES($1,$2,'deep-fixture-model','Deep fixture') RETURNING id",
    ).bind(provider).bind(format!("deep-chat-model-{agent}")).fetch_one(pool).await.unwrap();
    sqlx::query("UPDATE llm_profiles p SET text_standard_llm_id = $1 FROM agents a WHERE a.id = $2 AND p.id = a.profile_id")
        .bind(model).bind(agent).execute(pool).await.unwrap();
    model
}

async fn seed_legacy_deep(
    pool: &PgPool,
    room: Uuid,
    agent: i32,
    owner: i32,
    target: &Value,
) -> Uuid {
    let session = Uuid::new_v4();
    let input = Uuid::new_v4();
    let reply = Uuid::new_v4();
    let mut tx = pool.begin().await.unwrap();
    sqlx::query(
        "INSERT INTO public.deep_sessions (id,room_id,agent_id,requester_user_id,driver_code,target)
         VALUES($1,$2,$3,$4,$5::jsonb->>'provider_code',$5)",
    )
    .bind(session)
    .bind(room)
    .bind(agent)
    .bind(owner)
    .bind(target)
    .execute(&mut *tx)
    .await
    .unwrap();
    for (id, direction, status, requester, reply_to, text) in [
        (
            input,
            "inbound",
            "admitted",
            Some(owner),
            None,
            "@deep Question historique.",
        ),
        (
            reply,
            "outbound",
            "accepted",
            None,
            Some(input.to_string()),
            "Réponse historique.",
        ),
    ] {
        sqlx::query(
            "INSERT INTO public.messenger_messages
              (id,connection_id,messenger_room_id,platform,remote_message_id,direction,status,requester_user_id,reply_to,text)
             SELECT $1,r.connection_id,r.id,'internal',$2,$3,$4,$5,$6,$7 FROM public.messenger_rooms r WHERE r.id=$8",
        )
        .bind(id)
        .bind(id.to_string())
        .bind(direction)
        .bind(status)
        .bind(requester)
        .bind(reply_to)
        .bind(text)
        .bind(room)
        .execute(&mut *tx)
        .await
        .unwrap();
    }
    sqlx::query(
        "INSERT INTO public.deep_submissions(id,session_id,message_id,response_message_id,state,last_sequence)
         VALUES(gen_random_uuid(),$1,$2,$3,'completed',0)",
    )
    .bind(session)
    .bind(input)
    .bind(reply)
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    session
}

async fn deep_status(
    pool: &PgPool,
    room: Uuid,
    body: &Value,
) -> (Option<Uuid>, Option<Uuid>, String, i32) {
    sqlx::query_as(
        "SELECT d.lease_token, d.response_message_id, d.state, (d.inference_admission->>'model_id')::integer
         FROM deep_submissions d JOIN messenger_messages m ON m.id = d.message_id
         WHERE m.messenger_room_id = $1 AND m.remote_message_id = $2",
    )
    .bind(room)
    .bind(body["client_message_id"].as_str().unwrap())
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn model(
    State((prompts, release)): State<(Arc<Mutex<Vec<Value>>>, Arc<Notify>)>,
    Json(request): Json<Value>,
) -> impl IntoResponse {
    let model = request["model"].as_str().unwrap().to_owned();
    assert!(matches!(
        model.as_str(),
        "chat-fixture-model" | "deep-fixture-model"
    ));
    assert_eq!(request["stream"], true);
    let first = {
        let mut prompts = prompts.lock().unwrap();
        let first = prompts.is_empty();
        prompts.push(request);
        first
    };
    let base = json!({"id":"chatcmpl_chat_fixture","object":"chat.completion.chunk","created":1,"model":model});
    let mut text = base.clone();
    text["choices"] =
        json!([{"index":0,"delta":{"role":"assistant","content":"Réponse "},"finish_reason":null}]);
    let mut suffix = base.clone();
    suffix["choices"] = json!([{"index":0,"delta":{"content":"synthétique"},"finish_reason":null}]);
    let mut end = base;
    end["choices"] = json!([{"index":0,"delta":{},"finish_reason":"stop"}]);
    end["usage"] = json!({"prompt_tokens":7,"completion_tokens":3,"total_tokens":10});
    (
        [("content-type", "text/event-stream")],
        Body::from_stream(async_stream::stream! {
            yield Ok::<_, Infallible>(format!("data: {text}\n\n"));
            if first { release.notified().await; }
            yield Ok::<_, Infallible>(format!("data: {suffix}\n\ndata: {end}\n\ndata: [DONE]\n\n"));
        }),
    )
}
