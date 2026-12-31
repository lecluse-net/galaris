use std::sync::Arc;

use reqwest::Client;
use serde_json::{Value, json};
use sqlx::{PgPool, postgres::PgPoolOptions};
use tokio_util::sync::CancellationToken;

use super::*;
use crate::{
    app::{
        chat::{
            message_router::tests::{create_room, new_user, token},
            room_list_router,
        },
        inference::transport::provider_transport,
    },
    core::{crypto::Encryption, params},
};

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_chat_read_markers_are_visible_scoped_and_monotone() {
    let pool = PgPoolOptions::new()
        .max_connections(6)
        .connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test",
    );
    let room = Uuid::new_v4();
    let (owner, owner_email) = new_user(&pool, &format!("marker-owner-{room}")).await;
    let (outsider, outsider_email) = new_user(&pool, &format!("marker-outsider-{room}")).await;
    let (agent, connection, _, member) =
        create_room(&pool, room, owner, "http://fixture.invalid/v1").await;
    let access = role(&pool, &format!("marker-read-{room}"), ACCESS).await;
    let other_role = role(&pool, &format!("marker-send-{room}"), "CHAT_SEND").await;
    sqlx::query(
        "INSERT INTO public.assignments (user_id, role_id, is_default)
         VALUES ($1,$2,true), ($1,$3,false), ($4,$2,true)",
    )
    .bind(owner)
    .bind(access)
    .bind(other_role)
    .bind(outsider)
    .execute(&pool)
    .await
    .unwrap();

    let other_room = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO messenger_rooms(id,connection_id,external_id,label,kind,conversation_type)
         VALUES ($1,$2,$1::uuid::text,'Synthetic empty room','direct','text')",
    )
    .bind(other_room)
    .bind(connection)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO messenger_room_users(room_id,user_id,role)
         SELECT $1,user_id,role FROM messenger_room_users WHERE room_id=$2",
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
    let reader = token(owner, &owner_email, access, &key);
    let denied_role = token(owner, &owner_email, other_role, &key);
    let stranger = token(outsider, &outsider_email, access, &key);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let state = AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: Some(encryption),
        shutdown: CancellationToken::new(),
    };
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            routes().merge(room_list_router::routes()).with_state(state),
        )
        .await
        .unwrap();
    });
    let transport = provider_transport().unwrap();
    let client = transport.inner().unwrap();
    let rooms = format!("http://{addr}/api/chat/rooms");
    let marker = format!("{rooms}/{room}/read");
    let empty_marker = format!("{rooms}/{other_room}/read");

    assert_eq!(
        client
            .post(&marker)
            .json(&json!({}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED,
    );
    for denied in [&denied_role, &stranger] {
        assert_eq!(
            mark(client, &marker, denied, json!({})).await.0,
            StatusCode::FORBIDDEN
        );
    }
    assert_eq!(
        mark(
            client,
            &format!("{marker}?agent_id={agent}"),
            &reader,
            json!({})
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    for invalid in [Value::Null, json!([null]), json!({"message_id":"invalid"})] {
        assert_eq!(
            mark(client, &marker, &reader, invalid).await.0,
            StatusCode::UNPROCESSABLE_ENTITY
        );
    }
    for empty in [json!({"message_id":null}), json!({})] {
        assert_eq!(
            mark(client, &empty_marker, &reader, empty).await,
            (StatusCode::OK, json!({"ok":true}))
        );
    }
    assert_eq!(cursor(&pool, other_room, member).await, (None, None));

    let oldest = message(&pool, room, false, false).await;
    let middle = message(&pool, room, false, false).await;
    let newest = message(&pool, room, false, false).await;
    let foreign = message(&pool, other_room, false, false).await;
    let pending = message(&pool, room, true, false).await;
    let deleted = message(&pool, room, false, true).await;
    for (id, _) in [foreign, pending, deleted] {
        assert_eq!(
            mark(client, &marker, &reader, json!({"message_id":id}))
                .await
                .0,
            StatusCode::NOT_FOUND
        );
    }
    assert_eq!(cursor(&pool, room, member).await, (None, None));
    assert_eq!(unread(client, &rooms, &reader, room).await, 3);

    assert_eq!(
        mark(client, &marker, &reader, json!({"message_id":oldest.0})).await,
        (StatusCode::OK, json!({"ok":true}))
    );
    assert_eq!(
        cursor(&pool, room, member).await,
        (Some(oldest.0), Some(oldest.1))
    );
    assert_eq!(unread(client, &rooms, &reader, room).await, 2);

    let (early, late) = tokio::join!(
        mark(client, &marker, &reader, json!({"message_id":middle.0})),
        mark(client, &marker, &reader, json!({"message_id":newest.0})),
    );
    for acknowledgement in [
        early,
        late,
        mark(client, &marker, &reader, json!({"message_id":oldest.0})).await,
    ] {
        assert_eq!(acknowledgement, (StatusCode::OK, json!({"ok":true})));
    }
    assert_eq!(
        cursor(&pool, room, member).await,
        (Some(newest.0), Some(newest.1))
    );
    assert_eq!(unread(client, &rooms, &reader, room).await, 0);

    let mut notices = sqlx::postgres::PgListener::connect_with(&pool).await.unwrap();
    notices.listen("galaris_realtime").await.unwrap();
    notices.listen("marker_barrier").await.unwrap();
    let delivered = message(&pool, room, false, false).await;
    message(&pool, room, true, false).await;
    assert_eq!(
        mark(client, &marker, &reader, json!({"message_id":null})).await,
        (StatusCode::OK, json!({"ok":true}))
    );
    assert_eq!(
        cursor(&pool, room, member).await,
        (Some(delivered.0), Some(delivered.1))
    );
    assert_eq!(cursor(&pool, other_room, member).await, (None, None));

    let external = Uuid::new_v4();
    let remote = external_member(&pool, agent, owner, external).await;
    let remote_url = format!("{rooms}/{external}/read?agent_id=oops");
    let first = message(&pool, external, false, false).await;
    let latest = message(&pool, external, false, false).await;
    sqlx::query("UPDATE messenger_messages SET platform='matrix' WHERE messenger_room_id=$1")
        .bind(external)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        mark(client, &remote_url, &reader, json!({})).await.0,
        StatusCode::FORBIDDEN
    );
    sqlx::query("UPDATE messenger_users SET galaris_user_id=$1 WHERE id=$2")
        .bind(owner)
        .bind(remote)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        mark(client, &remote_url, &reader, json!({"message_id":delivered.0})).await.0,
        StatusCode::NOT_FOUND
    );
    for body in [json!({}), json!({"message_id":latest.0}), json!({"message_id":first.0})] {
        assert_eq!(
            mark(client, &remote_url, &reader, body).await,
            (StatusCode::OK, json!({"ok":true}))
        );
    }
    assert_eq!(cursor(&pool, external, remote).await, (Some(latest.0), Some(latest.1)));

    // Drain through a committed barrier to catch duplicate notices without a sleep.
    sqlx::query("SELECT pg_notify('marker_barrier',$1)")
        .bind(room.to_string())
        .execute(&pool)
        .await
        .unwrap();
    let events = tokio::time::timeout(std::time::Duration::from_secs(3), async {
        let mut events = Vec::new();
        loop {
            let notice = notices.recv().await.unwrap();
            if notice.channel() == "marker_barrier" {
                if notice.payload() == room.to_string() {
                    break events;
                }
                continue;
            }
            let event: Value = serde_json::from_str(notice.payload()).unwrap();
            if event["data"]["user_id"] == owner {
                events.push(event);
            }
        }
    })
    .await
    .unwrap();
    let scope = json!({"name":"chat.scope_changed","room":null,"data":{"user_id":owner}});
    let relay = json!({"name":"chat.read_marker","room":null,"data":{
        "user_id":owner,"role_id":access,"room_id":external,"message_id":latest.0
    }});
    assert_eq!(events, vec![scope.clone(), scope, relay]);

    sqlx::query("DELETE FROM public.messenger_room_users WHERE room_id=$1 AND user_id=$2")
        .bind(room)
        .bind(member)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        mark(client, &marker, &reader, json!({})).await.0,
        StatusCode::FORBIDDEN
    );
    server.abort();
}

async fn external_member(pool: &PgPool, agent: i32, viewer: i32, room: Uuid) -> Uuid {
    sqlx::query_scalar(
        "WITH service AS (
            INSERT INTO public.services(code,label,description,connection_schema,messenger_config)
            VALUES($1,'Synthetic bridge','','{}','{\"service\":\"matrix\"}') RETURNING id
         ), account AS (
            INSERT INTO public.connections(agent_id,service_id,active)
            SELECT $2,id,true FROM service RETURNING id
         ), room AS (
            INSERT INTO public.messenger_rooms(id,connection_id,external_id,label,kind,conversation_type)
            SELECT $3,id,'remote-room','Remote room','group','text' FROM account RETURNING id
         ), identity_row AS (
            INSERT INTO public.messenger_users(id,service_id,external_id,display_name)
            SELECT gen_random_uuid(),id,$4,'Provider name' FROM service RETURNING id
         )
         INSERT INTO public.messenger_room_users(room_id,user_id)
         SELECT room.id,identity_row.id FROM room CROSS JOIN identity_row RETURNING user_id",
    )
    .bind(format!("read-{}", &room.to_string()[..12]))
    .bind(agent)
    .bind(room)
    .bind(format!("user:{viewer}"))
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn role(pool: &PgPool, name: &str, privilege: &str) -> i32 {
    sqlx::query_scalar(
        "WITH role AS (INSERT INTO public.roles(code) VALUES ($1) RETURNING id)
         INSERT INTO public.role_privileges(role_id,privilege_id)
         SELECT role.id,privilege.id FROM role CROSS JOIN public.privileges privilege
         WHERE privilege.code=$2 RETURNING role_id",
    )
    .bind(name)
    .bind(privilege)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn message(pool: &PgPool, room: Uuid, pending: bool, deleted: bool) -> (Uuid, i64) {
    sqlx::query_as(
        "INSERT INTO public.messenger_messages
            (id,connection_id,service_id,platform, remote_message_id,direction,messenger_room_id,text,metadata,deleted_at)
         SELECT gen_random_uuid(),r.connection_id,c.service_id,'internal',gen_random_uuid()::text,
                'outbound',r.id,'Synthetic Chat message',jsonb_build_object('conversation_output_pending',$2::boolean),
                CASE WHEN $3::boolean THEN clock_timestamp() END
         FROM public.messenger_rooms r JOIN public.connections c ON c.id=r.connection_id
         WHERE r.id=$1 RETURNING id,journal_position",
    )
    .bind(room)
    .bind(pending)
    .bind(deleted)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn cursor(pool: &PgPool, room: Uuid, member: Uuid) -> (Option<Uuid>, Option<i64>) {
    sqlx::query_as(
        "SELECT last_read_message_id,read_through_position FROM public.messenger_room_users
         WHERE room_id=$1 AND user_id=$2",
    )
    .bind(room)
    .bind(member)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn mark(client: &Client, url: &str, reader: &str, body: Value) -> (StatusCode, Value) {
    let response = client
        .post(url)
        .bearer_auth(reader)
        .json(&body)
        .send()
        .await
        .unwrap();
    let status = response.status();
    (status, response.json().await.unwrap())
}

async fn unread(client: &Client, rooms: &str, reader: &str, room: Uuid) -> i64 {
    let response = client
        .get(format!("{rooms}?include_external=false"))
        .bearer_auth(reader)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let page: Value = response.json().await.unwrap();
    page["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["id"] == json!(room))
        .unwrap()["unread_count"]
        .as_i64()
        .unwrap()
}
