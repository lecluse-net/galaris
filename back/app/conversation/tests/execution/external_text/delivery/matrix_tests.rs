use super::*;
use crate::{
    app::{
        conversation::external_text_admission::{
            Admission, admit_observed_text, tests::complete_round,
        },
        messenger::external_ingress::{ObservedText, RoomKind, matrix as journal, push},
    },
    core::{crypto::Encryption, params},
};
use axum::{
    Json, Router,
    extract::{Request, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::json;
use sqlx::PgPool;
use std::sync::{Arc, Mutex};

type Error = Box<dyn std::error::Error>;
type Puts = Arc<Mutex<Vec<(String, Value)>>>;

async fn upstream(State(puts): State<Puts>, request: Request) -> Response {
    let path = request.uri().path().to_owned();
    if path.ends_with("/account/whoami") {
        return Json(json!({"user_id":"@bot:test"})).into_response();
    }
    if path.ends_with("/state/m.room.encryption") {
        if path.contains("encrypted") {
            return Json(json!({"algorithm":"m.megolm.v1.aes-sha2"})).into_response();
        }
        return StatusCode::NOT_FOUND.into_response();
    }
    if path.ends_with("/joined_members") {
        let mut joined = json!({"@bot:test":{},"@human:test":{}});
        if path.contains("group") {
            joined["@new:test"] = json!({});
        }
        return Json(json!({"joined":joined})).into_response();
    }
    if path.contains("/send/m.room.message/") && request.method() == axum::http::Method::PUT {
        let body = axum::body::to_bytes(request.into_body(), 65536)
            .await
            .unwrap();
        puts.lock()
            .unwrap()
            .push((path.clone(), serde_json::from_slice(&body).unwrap()));
        if path.contains("unknown") {
            return Json(json!({})).into_response();
        }
        return Json(json!({"event_id":"$response"})).into_response();
    }
    StatusCode::BAD_REQUEST.into_response()
}

async fn fixture(
    db: &mut Tx<'_>,
    pool: &PgPool,
    key: &Encryption,
    base: &str,
    room: &str,
) -> Result<(Scope, Uuid), Error> {
    let marker = Uuid::new_v4().simple();
    let agent_id:i32=sqlx::query_scalar(
        "WITH owner AS (
         INSERT INTO users(email,hashed_password,is_active) VALUES($1,'synthetic',true) RETURNING id
        ),title AS (INSERT INTO titles(label,gender) VALUES('Synthetic','N') RETURNING id)
        INSERT INTO agents(user_id,title_id,code,first_name,last_name) SELECT owner.id,title.id,$2,'Synthetic','Matrix' FROM owner,title RETURNING id"
    ).bind(format!("{marker}@example.invalid")).bind(format!("reply-{marker}")).fetch_one(&mut **db).await?;
    let (connection_id,service_id):(i32,i32)=sqlx::query_as(
        "WITH s AS (
           INSERT INTO services(code,label,description,connection_schema,messenger_config)
           VALUES($1,'Synthetic Matrix reply','',$2,$3) RETURNING id)
         INSERT INTO connections(service_id,agent_id,active) SELECT id,$4,true FROM s RETURNING id,service_id"
    ).bind(format!("reply-{marker}"))
     .bind(json!({"params":{"user_id":{"type":"string"},"token":{"type":"password"}}}))
     .bind(json!({"service":"matrix","settings":{"homeserver":base},"param_map":{"user_id":"user_id","token":"token"}}))
     .bind(agent_id).fetch_one(&mut **db).await?;
    let scope = Scope {
        connection_id,
        service_id,
        agent_id,
        protocol: "matrix",
    };
    sqlx::query(
        "INSERT INTO connection_params(connection_id,param_name,param_value) VALUES
        ($1,'token',$2),($1,'user_id','@bot:test')",
    )
    .bind(connection_id)
    .bind(key.encrypt("matrix-synthetic-credential"))
    .execute(&mut **db)
    .await?;
    let source = push::record(
        db,
        scope,
        ObservedText {
            remote_id: "$source",
            room_id: room,
            room_label: room,
            // The original direct fixture with a third member must stay private.
            room_kind: if room == "!authorized-group:test" {
                RoomKind::Group
            } else {
                RoomKind::Direct
            },
            sender_id: "@human:test",
            sender_label: "Synthetic",
            sender_profile: &Value::Null,
            recipient_id: "@bot:test",
            recipient_label: "Bot",
            text: "Synthetic direct message",
            reply_to: None,
            observed_at: chrono::Utc::now(),
        },
        None,
    )
    .await?;
    journal::acknowledge(
        db,
        scope,
        &crate::bridge::matrix::account_binding(base, "@bot:test"),
        None,
        "cursor",
        true,
    )
    .await?;
    let Admission::AwaitingConsent { round, decision } =
        admit_observed_text(db, scope, source).await?
    else {
        panic!("consent required");
    };
    sqlx::query(
        "UPDATE permission_decisions SET allowed=true,answered_at=clock_timestamp() WHERE id=$1",
    )
    .bind(decision)
    .execute(&mut **db)
    .await?;
    assert_eq!(
        admit_observed_text(db, scope, source).await?,
        Admission::Frozen { round }
    );
    complete_round(db, pool, key, scope, round).await?;
    Ok((scope, round))
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and exclusive Messenger settings"]
async fn postgres_matrix_delivery_rechecks_account_and_room_and_journals_effects()
-> Result<(), Error> {
    crate::subscribe_response_events();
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
    let key = Arc::new(Encryption::from_master_key(
        Some("synthetic Matrix credentials test only 01"),
        false,
    )?);
    let state = AppState {
        pool: pool.clone(),
        encryption: Some(key.clone()),
        secure_cookies: false,
        shutdown: Default::default(),
    };
    let puts = Puts::default();
    let mock = Router::new().fallback(upstream).with_state(puts.clone());
    let server = tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });
    let previous = params::stored_value(&pool, "MESSENGER_ENABLED_CHANNELS").await?;
    let mut db = pool.begin().await?;
    sqlx::query("UPDATE params SET value='[\"matrix\"]' WHERE name='MESSENGER_ENABLED_CHANNELS'")
        .execute(&mut *db)
        .await?;
    let (_, success) = fixture(&mut db, &pool, &key, &base, "!direct:test").await?;
    let (_, encrypted) = fixture(&mut db, &pool, &key, &base, "!encrypted:test").await?;
    let (_, group) = fixture(&mut db, &pool, &key, &base, "!group:test").await?;
    let (_, authorized_group) =
        fixture(&mut db, &pool, &key, &base, "!authorized-group:test").await?;
    let (_, unknown) = fixture(&mut db, &pool, &key, &base, "!unknown:test").await?;
    let (scope, revoked) = fixture(&mut db, &pool, &key, &base, "!rotated:test").await?;
    sqlx::query(
        "UPDATE connection_params SET param_value=$2 WHERE connection_id=$1 AND param_name='token'",
    )
    .bind(scope.connection_id)
    .bind(key.encrypt("rotated"))
    .execute(&mut *db)
    .await?;
    db.commit().await?;
    let result = async {
        let (a, b) = tokio::join!(one(&state, Some(success)), one(&state, Some(success)));
        let claimed = a? ^ b?;
        let mut stable = !one(&state, Some(success)).await?;
        for round in [encrypted, group, authorized_group, unknown, revoked] {
            stable &= one(&state, Some(round)).await? && !one(&state, Some(round)).await?;
        }
        Ok::<_, sqlx::Error>((claimed, stable))
    }
    .await;
    server.abort();
    sqlx::query("UPDATE params SET value=$1 WHERE name='MESSENGER_ENABLED_CHANNELS'")
        .bind(previous)
        .execute(&pool)
        .await?;
    assert_eq!(result?, (true, true));
    {
        let calls = puts.lock().unwrap();
        assert_eq!(calls.len(), 3);
        let id = Uuid::new_v5(&success, b"galaris:conversation:matrix:reply/v1");
        assert!(calls[0].0.ends_with(&format!("/send/m.room.message/{id}")));
        assert_eq!(
            calls[0].1,
            json!({"msgtype":"m.text","body":"Synthetic Matrix response",
            "m.relates_to":{"m.in_reply_to":{"event_id":"$source"}}})
        );
        assert!(calls[1].0.contains("authorized-group"));
        assert!(calls[2].0.contains("unknown"));
    }
    for (id, delivery) in [
        (success, "DELIVERED"),
        (encrypted, "UNKNOWN"),
        (group, "UNKNOWN"),
        (authorized_group, "DELIVERED"),
        (revoked, "SKIPPED"),
        (unknown, "UNKNOWN"),
    ] {
        let status: String =
            sqlx::query_scalar("SELECT delivery_state FROM conversation_rounds WHERE id=$1")
                .bind(id)
                .fetch_one(&pool)
                .await?;
        assert_eq!(status, delivery);
    }
    let receipt:(String,String)=sqlx::query_as("SELECT m.remote_message_id,m.reply_to FROM messenger_messages m
        JOIN conversation_round_messages x ON x.message_id=m.id AND x.role='output' WHERE x.round_id=$1")
        .bind(success).fetch_one(&pool).await?;
    assert_eq!(receipt, ("$response".to_owned(), "$source".to_owned()));
    Ok(())
}
