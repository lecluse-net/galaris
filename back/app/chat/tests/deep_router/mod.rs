use std::sync::Arc;

use serde_json::{Value, json};
use sqlx::{PgPool, postgres::PgPoolOptions};
use tokio_util::sync::CancellationToken;

use super::*;
use crate::{
    app::{
        chat::message_router::tests::{create_room, new_user, token},
        inference::transport::provider_transport,
    },
    core::{crypto::Encryption, params},
};

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL integration database after DbAdmin"]
async fn postgres_chat_deep_controls_replay_and_stop_with_current_room_authority() {
    let url = std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap();
    let pool = PgPoolOptions::new()
        .max_connections(4)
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
    let room_id = Uuid::new_v4();
    let unique = room_id.simple();
    let (owner, owner_email) = new_user(&pool, &format!("deep-owner-{unique}")).await;
    let (outsider, outsider_email) = new_user(&pool, &format!("deep-outsider-{unique}")).await;
    let (agent, connection, _, _) =
        create_room(&pool, room_id, owner, "http://fixture.invalid/v1").await;
    let read = role(&pool, &format!("deep-read-{unique}"), ACCESS).await;
    let write = role(&pool, &format!("deep-send-{unique}"), SEND).await;
    sqlx::query(
        "INSERT INTO public.assignments (user_id, role_id, is_default)
         VALUES ($1,$2,true), ($1,$3,false), ($4,$2,true)",
    )
    .bind(owner)
    .bind(read)
    .bind(write)
    .bind(outsider)
    .execute(&pool)
    .await
    .unwrap();
    let other_room = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.messenger_rooms (id, connection_id, external_id, label, kind, conversation_type)
         VALUES ($1,$2,$3,'Fixture','direct','text')",
    )
    .bind(other_room)
    .bind(connection)
    .bind(other_room.to_string())
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO public.messenger_room_users (room_id, user_id, role)
         SELECT $1,user_id,role FROM public.messenger_room_users WHERE room_id = $2",
    )
    .bind(other_room)
    .bind(room_id)
    .execute(&pool)
    .await
    .unwrap();
    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".into());
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let key = params::auth_key(&pool, &encryption).await.unwrap();
    let reader = token(owner, &owner_email, read, &key);
    let writer = token(owner, &owner_email, write, &key);
    let outsider = token(outsider, &outsider_email, read, &key);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let state = AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: Some(encryption),
        shutdown: CancellationToken::new(),
    };
    let server = tokio::spawn(async move {
        axum::serve(listener, routes().with_state(state))
            .await
            .unwrap()
    });
    let transport = provider_transport().unwrap();
    let client = transport.inner().unwrap();
    let endpoint = format!("http://{addr}/api/chat/rooms/{room_id}/deep");
    let read_room = || client.get(&endpoint).bearer_auth(&reader);
    assert_eq!(
        client.get(&endpoint).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        client
            .get(&endpoint)
            .bearer_auth(&outsider)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    // A user answering an approval holds their account before reading the
    // room. A concurrent refresh must leave that room available to them.
    let mut reviewer = pool.begin().await.unwrap();
    sqlx::query("SELECT id FROM users WHERE id=$1 FOR UPDATE")
        .bind(owner)
        .fetch_one(&mut *reviewer)
        .await
        .unwrap();
    let refreshing = read_room().send();
    tokio::pin!(refreshing);
    loop {
        tokio::select! {
            response = &mut refreshing => panic!("Expected an account lock wait, got {response:?}"),
            waiting = sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT FROM pg_locks WHERE relation='users'::regclass
                    AND pg_backend_pid()=ANY(pg_blocking_pids(pid)))"
            ).fetch_one(&mut *reviewer) => if waiting.unwrap() { break },
        }
    }
    sqlx::query("SELECT id FROM messenger_rooms WHERE id=$1 FOR SHARE SKIP LOCKED")
        .bind(room_id)
        .fetch_one(&mut *reviewer)
        .await
        .unwrap();
    reviewer.rollback().await.unwrap();
    assert_eq!(
        refreshing.await.unwrap().json::<Value>().await.unwrap(),
        json!({"enabled":false, "submissions":[]})
    );
    sqlx::query("INSERT INTO public.deep_room_modes (room_id, enabled) VALUES ($1, true)")
        .bind(room_id)
        .execute(&pool)
        .await
        .unwrap();
    let session = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.deep_sessions (id, room_id, agent_id, requester_user_id, driver_code, target)
         VALUES ($1,$2,$3,$4,'internal',$5)",
    )
    .bind(session)
    .bind(room_id)
    .bind(agent)
    .bind(owner)
    .bind(json!({"metadata":{"rust_native_text":true}}))
    .execute(&pool)
    .await
    .unwrap();
    let (failed, _) = submission(&pool, session, room_id, connection, "failed", 2).await;
    sqlx::query(
        "INSERT INTO public.deep_events (id, submission_id, sequence, kind, payload)
         VALUES (gen_random_uuid(),$1,1,'activity',$2),(gen_random_uuid(),$1,2,'failure',$3)",
    )
    .bind(failed)
    .bind(json!({"content":"Synthetic activity"}))
    .bind(json!({"code":"http","http_status":422,"detail":"Synthetic private detail"}))
    .execute(&pool)
    .await
    .unwrap();
    let (running, _) = submission(&pool, session, room_id, connection, "running", 0).await;
    let (queued, _) = submission(&pool, session, room_id, connection, "queued", 0).await;
    let snapshot = read_room()
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(snapshot["enabled"], true);
    let rows = snapshot["submissions"].as_array().unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0]["id"], json!(failed));
    assert_eq!(rows[0]["has_activity"], true);
    assert_eq!(rows[0]["failure"], json!({"code":"http","http_status":422}));
    assert_eq!(rows[1]["id"], json!(running));
    assert_eq!(rows[1]["stop_requested"], false);
    assert_eq!(rows[2]["id"], json!(queued));
    assert!(rows.iter().all(|row| row.get("can_fork").is_none()));
    assert_eq!(
        client.post(format!("{endpoint}/{failed}/fork"))
            .bearer_auth(&writer).send().await.unwrap().status(),
        StatusCode::NOT_FOUND
    );

    for _ in 0..51 {
        submission(&pool, session, room_id, connection, "cancelled", 0).await;
    }
    let complete: Value = read_room()
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let history = complete["submissions"].as_array().unwrap();
    assert_eq!(history.len(), 54);
    assert_eq!(history[0]["id"], json!(failed));
    assert_eq!(history[0]["failure"], json!({"code":"http","http_status":422}));
    assert_eq!(history[1]["id"], json!(running));
    assert_eq!(history[2]["id"], json!(queued));

    let replay = format!("{endpoint}/{failed}/events");
    let streamed = client.get(format!("{replay}?after=1"))
        .header("Accept", "application/x-ndjson")
        .bearer_auth(&reader).send().await.unwrap();
    assert_eq!(streamed.headers()["content-type"], "application/x-ndjson");
    let streamed = streamed.text().await.unwrap();
    let page = client
        .get(format!("{replay}?after=1&limit=1"))
        .bearer_auth(&reader)
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(
        page,
        json!([{"sequence":2,"kind":"failure","payload":{"code":"http","http_status":422}}])
    );
    assert_eq!(serde_json::from_str::<Value>(&streamed).unwrap(), page);
    assert_eq!(
        client
            .get(format!("{replay}?limit=501"))
            .bearer_auth(&reader)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        client
            .get(format!(
                "http://{addr}/api/chat/rooms/{other_room}/deep/{failed}/events"
            ))
            .bearer_auth(&reader)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    let stop = |id| client.post(format!("{endpoint}/{id}/stop"));
    assert_eq!(
        stop(running)
            .bearer_auth(&reader)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        status(&pool, running).await,
        ("running".into(), false, true)
    );
    for _ in 0..2 {
        assert_eq!(
            stop(running)
                .bearer_auth(&writer)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::NO_CONTENT
        );
    }
    assert_eq!(status(&pool, running).await, ("running".into(), true, true));
    assert_eq!(
        stop(queued)
            .bearer_auth(&writer)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        status(&pool, queued).await,
        ("cancelled".into(), false, false)
    );
    sqlx::query("UPDATE public.deep_submissions SET lease_until = now() - interval '1 second' WHERE id = $1")
        .bind(running).execute(&pool).await.unwrap();
    assert_eq!(
        stop(running)
            .bearer_auth(&writer)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        status(&pool, running).await,
        ("interrupted".into(), true, false)
    );

    // The historical driver did not mark its session as native Rust.
    // The authorised room owner can still cancel a queued message.
    sqlx::query("UPDATE deep_sessions SET target='{}'::jsonb WHERE id=$1")
        .bind(session)
        .execute(&pool)
        .await
        .unwrap();
    let (legacy, _) = submission(&pool, session, room_id, connection, "queued", 0).await;
    assert_eq!(
        stop(legacy)
            .bearer_auth(&writer)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(status(&pool, legacy).await.0, "cancelled");
    let (delivered, input) = submission(&pool, session, room_id, connection, "running", 0).await;
    sqlx::query(
        "INSERT INTO public.messenger_messages
            (id, connection_id, platform, remote_message_id, direction, messenger_room_id, reply_to, status, metadata)
         VALUES (gen_random_uuid(),$1,'internal',$2,'outbound',$3,$4,'accepted',$5)",
    )
    .bind(connection)
    .bind(Uuid::new_v4().to_string())
    .bind(room_id)
    .bind(input.to_string())
    .bind(json!({"deep_session":session,"deep_submission":delivered}))
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        stop(delivered)
            .bearer_auth(&writer)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        status(&pool, delivered).await,
        ("running".into(), false, true)
    );

    sqlx::query("UPDATE public.agents SET user_id = (SELECT id FROM public.users WHERE email = $1) WHERE id = $2")
        .bind(outsider_email).bind(agent).execute(&pool).await.unwrap();
    assert_eq!(
        read_room().send().await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    server.abort();
}

pub(super) async fn role(pool: &PgPool, name: &str, privilege: &str) -> i32 {
    sqlx::query_scalar(
        "WITH role AS (INSERT INTO public.roles (code) VALUES ($1) RETURNING id)
         INSERT INTO public.role_privileges (role_id, privilege_id)
         SELECT role.id, privilege.id FROM role CROSS JOIN public.privileges privilege
         WHERE privilege.code = $2 RETURNING role_id",
    )
    .bind(name)
    .bind(privilege)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn submission(
    pool: &PgPool,
    session: Uuid,
    room: Uuid,
    connection: i32,
    state: &str,
    sequence: i32,
) -> (Uuid, Uuid) {
    let id = Uuid::new_v4();
    let input = Uuid::new_v4();
    sqlx::query(
        "WITH input AS (
             INSERT INTO public.messenger_messages
                (id, connection_id, platform, remote_message_id, direction, messenger_room_id, status)
             VALUES ($1,$2,'internal',$3,'inbound',$4,'admitted') RETURNING id
         )
         INSERT INTO public.deep_submissions
            (id, session_id, message_id, state, last_sequence, lease_token, lease_until)
         SELECT $5,$6,input.id,$7,$8,
             CASE WHEN $7 = 'running' THEN gen_random_uuid() END,
             CASE WHEN $7 = 'running' THEN clock_timestamp() + interval '1 minute' END
         FROM input",
    )
    .bind(input)
    .bind(connection)
    .bind(input.to_string())
    .bind(room)
    .bind(id)
    .bind(session)
    .bind(state)
    .bind(sequence)
    .execute(pool)
    .await
    .unwrap();
    (id, input)
}

async fn status(pool: &PgPool, submission: Uuid) -> (String, bool, bool) {
    sqlx::query_as(
        "SELECT state, stop_requested, lease_token IS NOT NULL
         FROM public.deep_submissions WHERE id = $1",
    )
    .bind(submission)
    .fetch_one(pool)
    .await
    .unwrap()
}
