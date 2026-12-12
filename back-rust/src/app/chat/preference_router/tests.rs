use std::sync::Arc;

use reqwest::{Client, Method};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use super::*;
mod patch;
use crate::{
    app::chat::{
        history_router,
        message_router::tests::{new_user, token},
        push_delivery::{
            self, Outcome,
            tests::{Fixture, test_pool},
        },
    },
    core::params::{self, crypto::Encryption},
};

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL integration database after DbAdmin"]
async fn postgres_chat_room_preferences_are_personal_durable_and_fence_push() {
    let pool = test_pool().await;
    let fixture = Fixture::new(&pool).await;
    let stamp = Uuid::new_v4().simple().to_string();
    let (peer, peer_email) = new_user(&pool, &format!("room-pref-peer-{stamp}")).await;
    let (stranger, stranger_email) = new_user(&pool, &format!("room-pref-stranger-{stamp}")).await;
    sqlx::query("INSERT INTO public.assignments (user_id,role_id,is_default) VALUES ($1,$3,true),($2,$3,true)")
        .bind(peer).bind(stranger).bind(fixture.role).execute(&pool).await.unwrap();
    let peer_identity = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.messenger_users(id,service_id,external_id,galaris_user_id)
        SELECT $2,c.service_id,'user:' || $3::integer::text,$3 FROM public.messenger_rooms r
        JOIN public.connections c ON c.id=r.connection_id WHERE r.id=$1",
    )
    .bind(fixture.room)
    .bind(peer_identity)
    .bind(peer)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO public.messenger_room_users(room_id,user_id) VALUES($1,$2)")
        .bind(fixture.room)
        .bind(peer_identity)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE public.messenger_rooms SET kind='group' WHERE id=$1")
        .bind(fixture.room)
        .execute(&pool)
        .await
        .unwrap();

    let email: String = sqlx::query_scalar("SELECT email FROM public.users WHERE id=$1")
        .bind(fixture.viewer)
        .fetch_one(&pool)
        .await
        .unwrap();
    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".into());
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let key = params::auth_key(&pool, &encryption).await.unwrap();
    let viewer = token(fixture.viewer, &email, fixture.role, &key);
    let peer_token = token(peer, &peer_email, fixture.role, &key);
    let stranger = token(stranger, &stranger_email, fixture.role, &key);
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let native = format!("http://{}/api/chat", socket.local_addr().unwrap());
    let room = format!("{native}/rooms/{}", fixture.room);
    let mute = format!("{room}/mute");
    let archive = format!("{room}/archive");
    let state = AppState {
        pool: pool.clone(),
        encryption: Some(encryption),
        shutdown: CancellationToken::new(),
        secure_cookies: false,
    };
    let coexist = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let external = Uuid::new_v4();
    let chat = format!("http://{}/api/chat", coexist.local_addr().unwrap());
    let external_mute = format!("{chat}/rooms/{external}/mute");
    let profiles = crate::app::chat::profile_routes()
        .merge(history_router::coexist_routes())
        .with_state(state.clone());
    let coexist_server = tokio::spawn(async move { axum::serve(coexist, profiles).await.unwrap() });
    let server = tokio::spawn(async move {
        axum::serve(socket, history_router::routes().with_state(state))
            .await
            .unwrap()
    });
    let http = crate::app::llm::provider_resources::client().unwrap();
    let preferences = json!({"label":"  Échanges synthétiques  ","show_last_message":false});
    assert_eq!(
        request(&http, Method::PATCH, &room, &stranger, Some(&preferences))
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        request(
            &http,
            Method::POST,
            &mute,
            &stranger,
            Some(&json!({"muted":true}))
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    let invalid = json!({"label":" ","show_last_message":true});
    assert_eq!(
        request(&http, Method::PATCH, &room, &viewer, Some(&invalid))
            .await
            .0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let (status, local) = request(&http, Method::PATCH, &room, &viewer, Some(&preferences)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(local["id"], json!(fixture.room));
    assert_eq!(local["label"], "Échanges synthétiques");
    assert_eq!(local["show_last_message"], false);
    let reopened = request(&http, Method::GET, &room, &viewer, None).await.1;
    assert_eq!(reopened["label"], local["label"]);
    let other = request(&http, Method::GET, &room, &peer_token, None)
        .await
        .1;
    assert_eq!(other["label"], "Synthetic Push room");
    assert_eq!(other["show_last_message"], true);

    let mut notices = sqlx::postgres::PgListener::connect_with(&pool).await.unwrap();
    notices.listen("galaris_realtime").await.unwrap();
    let users = [fixture.viewer, peer];
    let mut expect_scope_change = async |user: i32| {
        scope_changed(&mut notices, &users, user).await;
    };
    let agent: i32 = sqlx::query_scalar("SELECT agent_id FROM public.messenger_users WHERE id=$1")
        .bind(fixture.sender)
        .fetch_one(&pool)
        .await
        .unwrap();
    let delegated = format!("{chat}/rooms/{}/mute?agent_id=bad&agent_id={agent}", fixture.room);
    let on = json!({"muted":true});
    assert_eq!(
        request(&http, Method::POST, &delegated, &viewer, Some(&on)).await.0,
        StatusCode::FORBIDDEN
    );
    fixture.grant("CHAT_IMPERSONATE", true).await;
    fixture.grant("AGENT_MANAGE_ALL", false).await;
    assert_eq!(
        request(&http, Method::POST, &delegated, &viewer, Some(&on)).await.0,
        StatusCode::FORBIDDEN
    );
    fixture.grant("AGENT_MANAGE_ALL", true).await;
    assert_eq!(
        request(&http, Method::POST, &delegated, &stranger, Some(&on)).await.0,
        StatusCode::NOT_FOUND
    );
    let enqueued = fixture.next().await;
    assert_eq!(
        request(
            &http,
            Method::POST,
            &delegated,
            &viewer,
            Some(&json!({"muted":true}))
        )
        .await,
        (StatusCode::OK, json!({"ok":true}))
    );
    expect_scope_change(fixture.viewer).await;
    assert!(
        !sqlx::query_scalar::<_, bool>(
            "SELECT muted FROM public.messenger_room_users WHERE room_id=$1 AND user_id=$2",
        )
        .bind(fixture.room)
        .bind(fixture.sender)
        .fetch_one(&pool)
        .await
        .unwrap()
    );
    fixture.grant("CHAT_IMPERSONATE", false).await;
    // The final query value controls the assertion. Malformed and nonpositive
    // values select the caller's own membership. Replays produce no notices.
    for suffix in ["", "0", "-1", "invalid"] {
        let replay = format!("{delegated}&agent_id={suffix}");
        assert_eq!(
            request(&http, Method::POST, &replay, &viewer, Some(&on)).await.0,
            StatusCode::OK
        );
    }
    // A different account's commit is an ordered barrier for the listener.
    for muted in [true, false] {
        let body = json!({"muted":muted});
        assert_eq!(
            request(&http, Method::POST, &mute, &peer_token, Some(&body)).await.0,
            StatusCode::OK
        );
        expect_scope_change(peer).await;
    }
    let mut dispatch = pool.begin().await.unwrap();
    assert!(
        push_delivery::prepare(&mut dispatch, &enqueued)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        push_delivery::finish(&mut dispatch, &enqueued, Outcome::Cancelled)
            .await
            .unwrap()
    );
    dispatch.commit().await.unwrap();
    assert_eq!(
        request(&http, Method::GET, &room, &viewer, None).await.1["muted"],
        true
    );
    assert_eq!(
        request(&http, Method::GET, &room, &peer_token, None)
            .await
            .1["muted"],
        false
    );

    assert_eq!(
        request(
            &http,
            Method::POST,
            &mute,
            &viewer,
            Some(&json!({"muted":false}))
        )
        .await
        .0,
        StatusCode::OK
    );
    expect_scope_change(fixture.viewer).await;
    let next = fixture.next().await;
    let mut dispatch = pool.begin().await.unwrap();
    let authorized = push_delivery::prepare(&mut dispatch, &next)
        .await
        .unwrap()
        .unwrap();
    assert!(!authorized.show_preview);
    assert!(
        push_delivery::finish(&mut dispatch, &next, Outcome::Cancelled)
            .await
            .unwrap()
    );
    dispatch.commit().await.unwrap();

    let (_, archived) = request(
        &http,
        Method::PATCH,
        &archive,
        &viewer,
        Some(&json!({"archived":true})),
    )
    .await;
    assert_eq!(archived["archived"], true);
    assert_eq!(archived["unread_count"], 0);
    assert_eq!(
        request(&http, Method::GET, &room, &peer_token, None)
            .await
            .1["archived"],
        false
    );
    let (_, restored) = request(
        &http,
        Method::PATCH,
        &archive,
        &viewer,
        Some(&json!({"archived":false})),
    )
    .await;
    assert_eq!(restored["archived"], false);
    assert_eq!(restored["unread_count"], 2);
    fixture.grant("CHAT_ACCESS", false).await;
    assert_eq!(
        request(
            &http,
            Method::POST,
            &mute,
            &viewer,
            Some(&json!({"muted":true}))
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    fixture.grant("CHAT_ACCESS", true).await;
    assert_eq!(
        request(&http, Method::GET, &room, &viewer, None).await.1["muted"],
        false
    );

    // A provider can use the native spelling as its own opaque identifier.
    // Only the explicit link, including after unlinking, determines access.
    let remote = Uuid::new_v4();
    sqlx::query(
        "WITH service AS (
             INSERT INTO public.services(code,label,description,connection_schema,messenger_config)
             VALUES($1,'Synthetic chat bridge','','{}','{\"service\":\"matrix\"}') RETURNING id
         ), account AS (
             INSERT INTO public.connections(agent_id,service_id,active)
             SELECT c.agent_id,s.id,true FROM public.connections c
             JOIN public.messenger_rooms r ON r.connection_id=c.id CROSS JOIN service s
             WHERE r.id=$2 RETURNING id
         ), room AS (
             INSERT INTO public.messenger_rooms(id,connection_id,external_id,label,kind,conversation_type)
             SELECT $3,id,'remote-room','Remote room','group','text' FROM account RETURNING id
         ), identity_row AS (
             INSERT INTO public.messenger_users(id,service_id,external_id,display_name)
             SELECT $4,id,$5,'Provider name' FROM service RETURNING id
         )
         INSERT INTO public.messenger_room_users(room_id,user_id)
         SELECT room.id,identity_row.id FROM room CROSS JOIN identity_row",
    )
    .bind(format!("mute-{}", &stamp[..12]))
    .bind(fixture.room)
    .bind(external)
    .bind(remote)
    .bind(format!("user:{}", fixture.viewer))
    .execute(&pool)
    .await
    .unwrap();
    let service = sqlx::query_scalar::<_, i32>(
        "SELECT service_id FROM public.messenger_users WHERE id=$1",
    )
    .bind(remote)
    .fetch_one(&pool)
    .await
    .unwrap();
    let identity = format!("{chat}/identities/{service}");
    let target = json!({"external_id": format!("  user:{}  ", fixture.viewer)});
    let peer_link = json!({"external_id":"different"});
    let (status, linked) = request(&http, Method::PUT, &identity, &viewer, Some(&target)).await;
    assert_eq!(status, StatusCode::OK, "{linked}");
    assert_eq!(linked["display_name"], "Provider name");
    assert_eq!(linked["source"], "matrix");
    expect_scope_change(fixture.viewer).await;
    assert_eq!(
        request(&http, Method::PUT, &identity, &peer_token, Some(&peer_link)).await.0,
        StatusCode::OK
    );
    expect_scope_change(peer).await;
    assert_eq!(
        request(&http, Method::PUT, &identity, &peer_token, Some(&target)).await.0,
        StatusCode::CONFLICT
    );
    let prior = sqlx::query_scalar::<_, String>(
        "SELECT external_id FROM public.messenger_users WHERE service_id=$1 AND galaris_user_id=$2",
    )
    .bind(service)
    .bind(peer)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(prior, "different");
    for (url, body, expected) in [
        (format!("{external_mute}?agent_id=1"), json!(true), StatusCode::FORBIDDEN),
        (external_mute.clone(), json!(2), StatusCode::UNPROCESSABLE_ENTITY),
        (external_mute.clone(), json!("ON"), StatusCode::OK),
    ] {
        assert_eq!(
            request(&http, Method::POST, &url, &viewer, Some(&json!({"muted":body}))).await.0,
            expected
        );
    }
    expect_scope_change(fixture.viewer).await;
    patch::external(&pool, &fixture, &http, &chat, external, &viewer, &peer_token).await;
    let document = Uuid::new_v4();
    let preference = format!("{chat}/documents/{document}/conversation");
    sqlx::query(
        "WITH config AS (
             INSERT INTO public.share_configs(id,resource_kind,global_access)
             VALUES(gen_random_uuid(),'document',1) RETURNING id
         )
         INSERT INTO public.documents(id,share_id,share_kind,title,owner_user_id,provider_code,
             resource_id,content_hash,media_type,content)
         SELECT $1,id,'document','Synthetic conversation',$2,'native',
             $1::uuid::text,repeat('0',64),'text/html','' FROM config",
    )
    .bind(document)
    .bind(fixture.viewer)
    .execute(&pool)
    .await
    .unwrap();
    let selected = json!({"room_id":external});
    let empty = json!({"room_id":null});
    assert_eq!(
        request(&http, Method::PUT, &preference, &viewer, Some(&selected)).await.0,
        StatusCode::FORBIDDEN
    );
    fixture.grant("DOCUMENT_ACCESS", true).await;
    assert_eq!(
        request(&http, Method::PUT, &preference, &viewer, Some(&selected)).await,
        (StatusCode::OK, selected.clone())
    );
    assert_eq!(
        request(&http, Method::GET, &preference, &viewer, None).await,
        (StatusCode::OK, selected.clone())
    );
    assert_eq!(
        request(&http, Method::GET, &preference, &peer_token, None).await,
        (StatusCode::OK, empty.clone())
    );
    assert_eq!(
        request(&http, Method::DELETE, &identity, &viewer, None).await,
        (StatusCode::OK, json!({"ok":true}))
    );
    expect_scope_change(fixture.viewer).await;
    assert_eq!(
        request(&http, Method::GET, &preference, &viewer, None).await,
        (StatusCode::OK, empty)
    );
    assert_eq!(
        request(&http, Method::PUT, &preference, &viewer, Some(&selected)).await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        request(&http, Method::POST, &external_mute, &viewer, Some(&json!({"muted":false}))).await.0,
        StatusCode::FORBIDDEN
    );
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT muted FROM public.messenger_room_users WHERE room_id=$1 AND user_id=$2",
        )
        .bind(external)
        .bind(remote)
        .fetch_one(&pool)
        .await
        .unwrap()
    );
    // Directory reconciliation can discover agents after users linked their
    // accounts. Both owners must still be able to remove their personal link.
    assert_eq!(
        request(&http, Method::PUT, &identity, &viewer, Some(&target)).await.0,
        StatusCode::OK
    );
    expect_scope_change(fixture.viewer).await;
    let converted = sqlx::query(
        "UPDATE public.messenger_users SET is_ai=true,
             agent_id=(SELECT agent_id FROM public.messenger_users WHERE id=$2)
         WHERE service_id=$1",
    )
    .bind(service)
    .bind(fixture.sender)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(converted.rows_affected(), 2);
    let identities = format!("{chat}/identities");
    let (status, mappings) = request(&http, Method::GET, &identities, &viewer, None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(mappings.as_array().unwrap().contains(&linked));
    assert_eq!(
        request(&http, Method::DELETE, &identity, &viewer, None).await.0,
        StatusCode::OK
    );
    expect_scope_change(fixture.viewer).await;
    // A detached bot is still ineligible. A rejected replacement must roll back.
    assert_eq!(
        request(&http, Method::PUT, &identity, &peer_token, Some(&target)).await.0,
        StatusCode::CONFLICT
    );
    let (_, mappings) = request(&http, Method::GET, &identities, &peer_token, None).await;
    assert!(mappings.as_array().unwrap().iter().any(|mapping| {
        mapping["service_id"] == service && mapping["external_id"] == "different"
    }));
    let replacement = json!({"external_id":"replacement"});
    let (status, updated) =
        request(&http, Method::PUT, &identity, &peer_token, Some(&replacement)).await;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated["external_id"], "replacement");
    expect_scope_change(peer).await;
    let detached = sqlx::query_scalar::<_, i64>(
        "SELECT count(*) FROM public.messenger_users
         WHERE service_id=$1 AND galaris_user_id IS NULL AND is_ai
           AND agent_id=(SELECT agent_id FROM public.messenger_users WHERE id=$2)",
    )
    .bind(service)
    .bind(fixture.sender)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(detached, 2);
    coexist_server.abort();
    server.abort();
}

async fn scope_changed(notices: &mut sqlx::postgres::PgListener, users: &[i32], user: i32) {
    let event = tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            let notice = notices.recv().await.unwrap();
            let payload: Value = serde_json::from_str(notice.payload()).unwrap();
            if payload["name"] == "chat.scope_changed"
                && users.iter().any(|id| payload["data"]["user_id"] == *id)
            {
                break payload;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(
        event,
        json!({"name":"chat.scope_changed","room":null,"data":{"user_id":user}})
    );
}

async fn request(
    http: &Client,
    method: Method,
    url: &str,
    token: &str,
    data: Option<&Value>,
) -> (StatusCode, Value) {
    let mut request = http
        .request(method, url)
        .bearer_auth(token)
        .timeout(std::time::Duration::from_secs(5));
    if let Some(data) = data {
        request = request.json(data);
    }
    let response = request.send().await.unwrap();
    let status = response.status();
    (status, response.json().await.unwrap())
}
