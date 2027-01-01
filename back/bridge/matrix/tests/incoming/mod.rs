use super::*;
use crate::core::{crypto::Encryption, params};
use axum::{
    Json, Router,
    extract::{Query, State},
    routing::get,
};
use sqlx::PgPool;
use uuid::Uuid;

#[test]
fn matrix_mentions_replies_files_and_invites_respect_account_policy() {
    let mut policy = Policy {
        users: ids(Some("@a:test; @b:test".to_owned())),
        rooms: ids(Some("!r:test".to_owned())),
        join: true,
        mention: true,
        ..Default::default()
    };
    let mut event = json!({"type":"m.room.message","sender":"@a:test","event_id":"$image","origin_server_ts":12345,
        "content":{"msgtype":"m.image","url":"mxc://home.test/img","filename":"../photo.jpg",
        "body":"> <@a:test> Quoted\n> text\n\nCaption","info":{"mimetype":"image/jpeg","size":42},
        "m.relates_to":{"m.in_reply_to":{"event_id":"$parent"}}}});
    let parse = |raw: &Value| message::observe(&policy, "@bot:test", "!r:test", raw).is_some();
    assert!(!parse(&event));
    event["content"]["m.mentions"] = json!({"user_ids":["@bot:test"]});
    assert!(parse(&event));
    assert!(message::observe(&policy, "@bot:test", "!hidden:test", &event).is_none());
    policy.direct.insert("!r:test".to_owned());
    event["content"]["m.mentions"] = json!({});
    let (observed, media, size) =
        message::observe(&policy, "@bot:test", "!r:test", &event).unwrap();
    assert_eq!(observed.text, "Caption");
    assert_eq!(observed.reply_to, Some("$parent"));
    assert_eq!(observed.observed_at.timestamp(), 12);
    assert_eq!(media.unwrap().name, "photo.jpg");
    assert_eq!(size, Some(42));
    for (field, value) in [
        ("file", json!({"key":"opaque"})),
        ("msgtype", json!("m.notice")),
        ("m.relates_to", json!({"rel_type":"m.replace"})),
        ("url", json!("https://example.invalid/x")),
    ] {
        let mut bad = event.clone();
        bad["content"][field] = value;
        assert!(message::observe(&policy, "@bot:test", "!r:test", &bad).is_none());
    }
    let mut invite = json!({"invite_state":{"events":[{"type":"m.room.member","sender":"@a:test",
        "state_key":"@bot:test","content":{"membership":"invite","is_direct":true}}]}});
    assert_eq!(
        policy.invitation("!r:test", &invite, "@bot:test"),
        Some(true)
    );
    assert_eq!(
        Policy {
            join: true,
            ..Default::default()
        }
        .invitation("!r:test", &invite, "@bot:test"),
        None
    );
    invite["invite_state"]["events"]
        .as_array_mut()
        .unwrap()
        .push(json!({"type":"m.room.encryption"}));
    assert_eq!(policy.invitation("!r:test", &invite, "@bot:test"), None);
}

async fn sync(
    State((pool, id)): State<(PgPool, i32)>,
    Query(params): Query<HashMap<String, String>>,
) -> Json<Value> {
    let next = match params.get("since").map(String::as_str) {
        None => {
            return Json(json!({"next_batch":"legacy/since","rooms":{"join":{
                "!direct:test":{"timeline":{"events":[
                    {"event_id":"$history","type":"m.room.message","sender":"@person:test",
                     "origin_server_ts":1,"content":{"body":"Imported history"}}
                ]}}
            }}}));
        }
        Some("legacy/since") => "next+1",
        Some("next+1") => {
            sqlx::query("UPDATE permission_decisions SET allowed=true WHERE agent_id=(SELECT agent_id FROM connections WHERE id=$1)")
                .bind(id).execute(&pool).await.unwrap();
            "next+2"
        }
        Some("next+2") => {
            sqlx::query("UPDATE connections SET active=false WHERE id=$1")
                .bind(id)
                .execute(&pool)
                .await
                .unwrap();
            return Json(
                json!({"next_batch":"untrusted","rooms":{"join":{"!direct:test":{"timeline":{"events":[
                    {"event_id":"$late","type":"m.room.message","sender":"@person:test","content":{"body":"Late"}}
                ]}}}}}),
            );
        }
        _ => return Json(json!({})),
    };
    let now = chrono::Utc::now().timestamp_millis();
    Json(
        json!({"next_batch":next,"rooms":{"join":{"!direct:test":{"timeline":{"events":[
            {"event_id":"$echo","type":"m.room.message","sender":"@bot:test","content":{"body":"Echo"}},
            {"event_id":"$text","type":"m.room.message","sender":"@person:test","origin_server_ts":now,
                "content":{"msgtype":"m.text","body":"A synthetic question"}},
            {"event_id":"$file","type":"m.room.message","sender":"@person:test","origin_server_ts":now,
                "content":{"msgtype":"m.audio","body":"sample.ogg","url":"mxc://home.test/recording","info":{"size":45}}},
            {"event_id":"$old","type":"m.room.message","sender":"@person:test","origin_server_ts":now-7_200_000,"content":{"body":"Archive"}},
            {"event_id":"$old-call","type":"m.call.invite","sender":"@person:test","origin_server_ts":1,"content":{}},
            {"event_id":"$signal","type":"m.call.invite","sender":"@person:test","origin_server_ts":now-10000,
              "content":{"version":"1","lifetime":120000,"call_id":"c","offer":{"type":"offer","sdp":"v=0"}}}
        ]}}}}}),
    )
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and exclusive Messenger settings"]
async fn postgres_matrix_sync_journals_before_ack_and_stops_on_revocation()
-> Result<(), Box<dyn std::error::Error>> {
    crate::subscribe_response_events();
    exercise_sync(None).await?;
    exercise_sync(Some("legacy/since")).await
}

async fn exercise_sync(resume: Option<&str>) -> Result<(), Box<dyn std::error::Error>> {
    crate::core::tls::install_default();
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await?,
        "rust_test"
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    let key = Arc::new(
        Encryption::from_master_key(Some("synthetic Matrix credentials test only 01"), false)
            .unwrap(),
    );
    let marker = Uuid::new_v4().simple();
    let agent_id:i32=sqlx::query_scalar(
        "WITH owner AS (
         INSERT INTO users(email,hashed_password,is_active) VALUES($1,'synthetic',true) RETURNING id
        ),title AS (INSERT INTO titles(label,gender) VALUES('Synthetic','N') RETURNING id)
        INSERT INTO agents(user_id,title_id,code,first_name,last_name) SELECT owner.id,title.id,$2,'Synthetic','Matrix' FROM owner,title RETURNING id"
    ).bind(format!("{marker}@example.invalid")).bind(format!("matrix-{marker}")).fetch_one(&pool).await?;
    let (connection_id,service_id):(i32,i32)=sqlx::query_as(
        "WITH s AS (
           INSERT INTO services(code,label,description,connection_schema,messenger_config,global_params)
           VALUES($1,'Synthetic Matrix','',$2,$3,$4) RETURNING id)
         INSERT INTO connections(service_id,agent_id,active) SELECT id,$5,true FROM s RETURNING id,service_id"
    ).bind(format!("sync-{marker}"))
     .bind(json!({"params":{"user_id":{"type":"string"},"token":{"type":"password"}}}))
     .bind(json!({"service":"matrix","settings":{"homeserver":base},"param_map":{"user_id":"user_id","token":"token"}}))
     .bind(json!({"user_id":{"value":"@bot:test","forced":true},"token":{"value":key.encrypt("synthetic"),"forced":true}}))
     .bind(agent_id).fetch_one(&pool).await?;
    sqlx::query(
        "INSERT INTO messenger_listener_state(connection_id,platform,cursor,protocol_cursors)
        VALUES($1,'matrix',$2,'{\"mail\":\"untouched\"}')",
    )
    .bind(connection_id)
    .bind(resume)
    .execute(&pool)
    .await?;
    let scope = Scope {
        connection_id,
        service_id,
        agent_id,
        protocol: "matrix",
    };
    let app = Router::new()
        .route(
            "/_matrix/client/v3/account/whoami",
            get(|| async { Json(json!({"user_id":"@bot:test"})) }),
        )
        .route(
            "/_matrix/client/v3/user/{user}/account_data/m.direct",
            get(|| async { Json(json!({"@person:test":["!direct:test"]})) }),
        )
        .route("/_matrix/client/v3/sync", get(sync))
        .with_state((pool.clone(), connection_id));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let state = AppState {
        pool: pool.clone(),
        encryption: Some(key),
        secure_cookies: false,
        shutdown: Default::default(),
    };
    let mut calls = subscribe(connection_id);
    let old = params::stored_value(&pool, "MESSENGER_ENABLED_CHANNELS").await?;
    sqlx::query("UPDATE params SET value='[\"matrix\"]' WHERE name='MESSENGER_ENABLED_CHANNELS'")
        .execute(&pool)
        .await?;
    let result =
        tokio::time::timeout(Duration::from_secs(8), receive_connection(&state, scope)).await;
    sqlx::query("UPDATE params SET value=$1 WHERE name='MESSENGER_ENABLED_CHANNELS'")
        .bind(old)
        .execute(&pool)
        .await?;
    server.abort();
    assert!(matches!(result, Ok(Err(Error::Revoked))), "{result:?}");
    let (room, signal) = calls.try_recv()?;
    assert_eq!(room, "!direct:test");
    assert_eq!(signal["event_id"], "$signal");
    assert!(calls.try_recv().is_err());
    let cursor: Value = sqlx::query_scalar(
        "SELECT protocol_cursors FROM messenger_listener_state WHERE connection_id=$1",
    )
    .bind(connection_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(cursor["matrix"], "next+2");
    assert_eq!(cursor["mail"], "untouched");
    let (total, admitted, archived, linked): (i64, i64, i64, i64) = sqlx::query_as(
        "SELECT count(*),count(*) FILTER(WHERE m.status='admitted'),
            count(*) FILTER(WHERE m.metadata#>>'{inbound_admission,disposition}'='dream_only'),
            count(r.id) FROM messenger_messages m
         LEFT JOIN conversation_round_messages x ON x.message_id=m.id AND x.role='input'
         LEFT JOIN conversation_rounds r ON r.id=x.round_id AND r.status='FROZEN'
         WHERE m.connection_id=$1",
    )
    .bind(connection_id)
    .fetch_one(&pool)
    .await?;
    // The existing sync cursor also covers delayed live messages.
    let imports = i64::from(resume.is_none());
    assert_eq!(
        (total, admitted, archived, linked),
        (3 + imports, 3 + imports, imports, 3)
    );
    let media:Value=sqlx::query_scalar("SELECT attachments FROM messenger_messages WHERE connection_id=$1 AND remote_message_id='$file'").bind(connection_id).fetch_one(&pool).await?;
    assert_eq!(media[0]["url"], "mxc://home.test/recording");
    assert_eq!(media[0]["size"], 45);
    Ok(())
}
