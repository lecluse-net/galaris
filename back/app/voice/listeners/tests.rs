use super::*;
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

#[tokio::test]
#[ignore = "requires disposable PostgreSQL after DbAdmin"]
async fn postgres_voice_listener_requires_opt_in_and_deduplicates_an_incoming_room() {
    crate::core::tls::install_default();
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    let (state, _, room) = crate::app::voice::browser::tests::fixture(&pool).await;
    let (agent_id,chat):(i32,i32)=sqlx::query_as("SELECT c.agent_id,c.id FROM messenger_rooms r JOIN connections c ON c.id=r.connection_id WHERE r.id=$1")
        .bind(room).fetch_one(&pool).await.unwrap();
    let local = "@bot:example.invalid";
    let key = state.encryption.as_ref().unwrap();
    let (connection_id,service_id):(i32,i32)=sqlx::query_as(
        "WITH service AS (
            INSERT INTO services(code,label,description,connection_schema,messenger_config,global_params)
             VALUES ($1,'Synthetic calls','',$2,$3,$4) RETURNING id)
             INSERT INTO connections(service_id,agent_id,active) SELECT id,$5,true FROM service RETURNING id,service_id")
            .bind(format!("voice-{}",Uuid::new_v4().simple()))
            .bind(json!({"params":{"account":{"type":"string"},"credential":{"type":"password"}}}))
            .bind(json!({"service":"matrix","settings":{"homeserver":"https://example.invalid"},"param_map":{"user_id":"account","token":"credential"}}))
            .bind(json!({"account":{"value":local,"forced":true},"credential":{"value":key.encrypt("synthetic-test"),"forced":true}}))
            .bind(agent_id).fetch_one(&pool).await.unwrap();
    let previous = crate::core::params::stored_value(&pool, "MESSENGER_ENABLED_CHANNELS")
        .await
        .unwrap();
    sqlx::query("UPDATE params SET value=$1 WHERE name='MESSENGER_ENABLED_CHANNELS'")
        .bind(r#"["internal","matrix"]"#)
        .execute(&pool)
        .await
        .unwrap();
    let scope = Scope {
        connection_id,
        service_id,
        agent_id,
        protocol: "matrix",
    };
    let account = Account::load(&state, scope).await.unwrap();
    assert!(!current(&state, scope, &account).await);
    sqlx::query("INSERT INTO connection_params(connection_id,param_name,param_value) VALUES($1,'voice.auto_answer','true')")
        .bind(chat).execute(&pool).await.unwrap();
    sqlx::query("UPDATE agents SET agent_driver='claude_embedded' WHERE id=$1")
        .bind(agent_id)
        .execute(&pool)
        .await
        .unwrap();
    assert!(current(&state, scope, &account).await);
    let incoming = async || {
        Call::start(
            &state,
            scope,
            &account,
            "!test:example.invalid",
            "example-call",
            local,
            "@guest:example.invalid",
        )
        .await
    };
    let (left, right) = tokio::join!(incoming(), incoming());
    assert_ne!(left.is_some(), right.is_some());
    let session = left.or(right).unwrap();
    let (id, count): (Uuid, i64) = sqlx::query_as(
        "SELECT s.id,count(*) FROM voice_sessions s
         JOIN messenger_rooms r ON r.id=s.messenger_room_id
         JOIN messenger_room_users u ON u.room_id=r.id
         WHERE r.connection_id=$1 AND r.external_id='matrix:call:example-call'
           AND r.kind='direct' AND r.conversation_type='audio' AND s.status='ACTIVE' GROUP BY s.id",
    )
    .bind(connection_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(count, 2);
    session.finish(false).await;
    assert!(incoming().await.is_none());
    assert!(
        crate::app::voice::ownership::audio_stopped(&pool, id)
            .await
            .unwrap()
    );
    sqlx::query("UPDATE connection_params SET param_value='false' WHERE connection_id=$1 AND param_name='voice.auto_answer'")
        .bind(chat).execute(&pool).await.unwrap();
    assert!(!current(&state, scope, &account).await);
    sqlx::query("UPDATE params SET value=$1 WHERE name='MESSENGER_ENABLED_CHANNELS'")
        .bind(previous)
        .execute(&pool)
        .await
        .unwrap();
}
