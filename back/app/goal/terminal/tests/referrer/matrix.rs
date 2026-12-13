use super::*;
use crate::app::{
    conversation::external_text_admission::{Admission, admit_observed_text},
    messenger::external_ingress::{ObservedText, RoomKind, Scope, matrix, push},
};
use axum::{
    extract::Request,
    response::{IntoResponse, Response},
};
use sqlx::PgPool;
type Error = Box<dyn std::error::Error>;

pub(super) async fn upstream(request: Request) -> Response {
    let path = request.uri().path();
    if path.ends_with("/account/whoami") {
        return Json(json!({"user_id":"@bot:test"})).into_response();
    }
    if path.ends_with("/state/m.room.encryption") {
        return StatusCode::NOT_FOUND.into_response();
    }
    if path.ends_with("/joined_members") {
        return Json(json!({"joined":{"@bot:test":{},"@human:test":{}}})).into_response();
    }
    if path.contains("/send/m.room.message/") && request.method() == axum::http::Method::PUT {
        let bytes = axum::body::to_bytes(request.into_body(), 65536)
            .await
            .unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert!(body["body"].as_str().unwrap().contains("Which option?"));
        assert_eq!(body["m.relates_to"]["m.in_reply_to"]["event_id"], "$source");
        return Json(json!({"event_id":"$question"})).into_response();
    }
    StatusCode::BAD_REQUEST.into_response()
}

fn observation(reply: bool) -> ObservedText<'static> {
    ObservedText {
        remote_id: if reply { "$answer" } else { "$source" },
        room_id: "!direct:test",
        room_label: "Direct",
        room_kind: RoomKind::Direct,
        sender_id: "@human:test",
        sender_label: "Reviewer",
        sender_profile: &Value::Null,
        recipient_id: "@bot:test",
        recipient_label: "Bot",
        text: if reply {
            "Option Amber"
        } else {
            "Start review"
        },
        reply_to: reply.then_some("$question"),
        observed_at: chrono::Utc::now(),
    }
}

pub(super) async fn setup(
    pool: &PgPool,
    key: &Encryption,
    agent_id: i32,
    user: i32,
    base: &str,
) -> Result<Scope, Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("UPDATE params SET value='[\"internal\",\"matrix\"]' WHERE name='MESSENGER_ENABLED_CHANNELS'").execute(&mut *tx).await?;
    let (connection_id,service_id):(i32,i32)=sqlx::query_as(
        "WITH s AS (INSERT INTO services(code,label,description,connection_schema,messenger_config)
           VALUES($1,'Synthetic review','',$2,$3) RETURNING id)
         INSERT INTO connections(service_id,agent_id,active) SELECT id,$4,true FROM s RETURNING id,service_id"
    ).bind(format!("review-{}",Uuid::new_v4().simple()))
     .bind(json!({"params":{"user_id":{"type":"string"},"token":{"type":"password"}}}))
     .bind(json!({"service":"matrix","settings":{"homeserver":base},"param_map":{"user_id":"user_id","token":"token"}}))
     .bind(agent_id).fetch_one(&mut *tx).await?;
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
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO messenger_users(id,service_id,external_id,display_name,galaris_user_id,is_ai)
         VALUES(gen_random_uuid(),$1,'@human:test','Reviewer',$2,false)",
    )
    .bind(service_id)
    .bind(user)
    .execute(&mut *tx)
    .await?;
    let source = push::record(&mut tx, scope, observation(false), None).await?;
    matrix::acknowledge(
        &mut tx,
        scope,
        &crate::bridge::matrix::account_binding(base, "@bot:test"),
        None,
        "cursor",
        true,
    )
    .await?;
    assert!(matches!(
        admit_observed_text(&mut tx, scope, source).await?,
        Admission::Frozen { .. }
    ));
    tx.commit().await?;
    Ok(scope)
}

pub(super) async fn reply(pool: &PgPool, scope: Scope, room: &str) -> Result<(), Error> {
    tokio::time::timeout(Duration::from_secs(10), async {
        while !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM messenger_interactions
            WHERE room_id=$1 AND prompt_message_id IS NOT NULL AND status='PENDING')",
        )
        .bind(room)
        .fetch_one(pool)
        .await
        .unwrap()
        {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await?;
    let mut tx = pool.begin().await?;
    let message = push::record(&mut tx, scope, observation(true), None).await?;
    for _ in 0..2 {
        assert_eq!(
            admit_observed_text(&mut tx, scope, message).await?,
            Admission::GoalReply
        );
    }
    assert!(
        !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM conversation_round_messages WHERE message_id=$1)"
        )
        .bind(message)
        .fetch_one(&mut *tx)
        .await?
    );
    tx.commit().await?;
    Ok(())
}
