use std::sync::Arc;

use super::*;
use crate::core::{params::crypto::Encryption, user};
use axum::response::IntoResponse;

async fn actor(pool: &PgPool, id: i32, role: i32) -> Actor {
    Actor {
        user: user::profile(pool, id).await.unwrap(),
        role_id: Some(role),
        web_session: true,
        session_family: None,
        auth_version: sqlx::query_scalar("SELECT auth_version FROM users WHERE id=$1")
            .bind(id)
            .fetch_one(pool)
            .await
            .unwrap(),
        api_token_label: None,
        api_token_hash: None,
    }
}

pub(crate) async fn fixture(pool: &PgPool) -> (AppState, Actor, Uuid) {
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(pool)
            .await
            .unwrap(),
        "rust_test"
    );
    let code = format!("voice-{}", Uuid::new_v4().simple());
    let users = sqlx::query_scalar::<_, i32>(
        "INSERT INTO users(email,hashed_password,is_active)
         VALUES($1,'synthetic',true),($2,'synthetic',true) RETURNING id",
    )
    .bind(format!("{code}@example.invalid"))
    .bind(format!("manager-{code}@example.invalid"))
    .fetch_all(pool)
    .await
    .unwrap();
    let (viewer, manager) = (users[0], users[1]);
    let role: i32 = sqlx::query_scalar("INSERT INTO roles(code) VALUES($1) RETURNING id")
        .bind(&code)
        .fetch_one(pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO assignments(user_id,role_id,is_default) VALUES($1,$2,true),($3,$2,true)",
    )
    .bind(viewer)
    .bind(role)
    .bind(manager)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO role_privileges(role_id,privilege_id) SELECT $1,id FROM privileges WHERE code='CHAT_CALL'")
        .bind(role).execute(pool).await.unwrap();
    let model:i32=sqlx::query_scalar(
        r#"WITH provider AS (
            INSERT INTO llm_providers(name,provider_type,base_url,api_key)
            VALUES($1,'openai-api','http://127.0.0.1:8081/v1','synthetic-key') RETURNING id)
           INSERT INTO llms(llm_provider_id,code,llm_name,label,primary_capability,service_capabilities)
           SELECT id,$1,'test','Synthetic','speech','["speech","realtime_conversation"]' FROM provider RETURNING id"#)
        .bind(&code).fetch_one(pool).await.unwrap();
    let agent: i32 = sqlx::query_scalar(
        "WITH title AS (INSERT INTO titles(label,gender) VALUES ('Browser','N') RETURNING id)
         INSERT INTO agents(user_id,title_id,code,first_name,last_name,voice)
         SELECT $1,id,$2,'Synthetic','Voice',$3 FROM title RETURNING id",
    )
    .bind(manager)
    .bind(&code)
    .bind(format!("realtime:{model}:echo"))
    .fetch_one(pool)
    .await
    .unwrap();
    let (connection, service): (i32, i32) = sqlx::query_as(
        "INSERT INTO connections(agent_id,service_id,active)
         SELECT $1,id,true FROM services WHERE code='chat' RETURNING id,service_id",
    )
    .bind(agent)
    .fetch_one(pool)
    .await
    .unwrap();
    let room:Uuid=sqlx::query_scalar(
        "INSERT INTO messenger_rooms(id,connection_id,external_id,label,kind,conversation_type)
         VALUES(gen_random_uuid(),$1,gen_random_uuid()::text,'Fixture','direct','text') RETURNING id")
        .bind(connection).fetch_one(pool).await.unwrap();
    sqlx::query(
        "WITH identities AS (
           INSERT INTO messenger_users(id,service_id,external_id,agent_id,galaris_user_id,is_ai)
           VALUES(gen_random_uuid(),$1,'agent:'||$2::integer::text,$2,NULL,true),
                 (gen_random_uuid(),$1,'user:'||$3::integer::text,NULL,$3,false)
           RETURNING id,is_ai)
         INSERT INTO messenger_room_users(room_id,user_id,role)
         SELECT $4,id,CASE WHEN is_ai THEN 'member' ELSE 'owner' END FROM identities",
    )
    .bind(service)
    .bind(agent)
    .bind(viewer)
    .bind(room)
    .execute(pool)
    .await
    .unwrap();
    let state = AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: Some(Arc::new(
            Encryption::from_master_key(Some("synthetic legacy master passphrase 01"), false)
                .unwrap(),
        )),
        shutdown: tokio_util::sync::CancellationToken::new(),
    };
    (state, actor(pool, viewer, role).await, room)
}

#[tokio::test]
#[ignore = "requires PostgreSQL rust_test initialized by Native DbAdmin"]
async fn postgres_voice_browser_serializes_starts_and_observes_live_revocation() {
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    let (state, caller, room) = fixture(&pool).await;
    let role = caller.role_id.unwrap();
    let viewer = caller.user.id;
    let other: i32 =
        sqlx::query_scalar("SELECT user_id FROM assignments WHERE role_id=$1 AND user_id<>$2")
            .bind(role)
            .bind(viewer)
            .fetch_one(&pool)
            .await
            .unwrap();
    let open = async |user| {
        start(
            &state,
            actor(&pool, user, role).await,
            &HeaderMap::new(),
            room,
        )
        .await
    };
    assert_eq!(
        open(other).await.err().unwrap().into_response().status(),
        StatusCode::NOT_FOUND
    );
    let (a, b) = tokio::join!(open(viewer), open(viewer));
    let (mut live, denied) = match (a, b) {
        (Ok(s), Err(e)) | (Err(e), Ok(s)) => (s, e),
        _ => panic!("only one active audio session can own the room"),
    };
    assert_eq!(denied.into_response().status(), StatusCode::CONFLICT);
    let id = live.id;
    let round:Uuid=sqlx::query_scalar(
        "INSERT INTO conversation_rounds(id,room_id,voice_session_id,sequence,status,lease_token,lease_owner,lease_expires_at,attempt_count)
         VALUES(gen_random_uuid(),$1,$2,1,'RUNNING',gen_random_uuid(),'fixture',now()+interval '30 seconds',1) RETURNING id")
        .bind(room).bind(id).fetch_one(&pool).await.unwrap();
    sqlx::query(
        "INSERT INTO conversation_round_attempts(id,round_id,attempt_number,worker_id,lease_token)
         SELECT gen_random_uuid(),id,1,'fixture',lease_token FROM conversation_rounds WHERE id=$1",
    )
    .bind(round)
    .execute(&pool)
    .await
    .unwrap();
    live.finish(&pool, false).await.unwrap();
    live.finish(&pool, true).await.unwrap();
    let closed:bool=sqlx::query_scalar(
        "SELECT s.status='COMPLETED' AND s.finished_at IS NOT NULL AND s.requester_user_id=$2
          AND r.status='INTERRUPTED' AND r.lease_token IS NULL AND a.status='INTERRUPTED' AND a.finished_at IS NOT NULL
         FROM voice_sessions s JOIN conversation_rounds r ON r.voice_session_id=s.id
         JOIN conversation_round_attempts a ON a.round_id=r.id WHERE s.id=$1")
        .bind(id).bind(viewer).fetch_one(&pool).await.unwrap();
    assert!(closed);
    assert!(!ownership::audio_stopped(&pool, id).await.unwrap());
    drop(live);
    tokio::time::timeout(Duration::from_secs(3), async {
        while !ownership::audio_stopped(&pool, id).await.unwrap() {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();

    let mut cancelled = open(viewer).await.unwrap();
    sqlx::query("UPDATE voice_sessions SET status='CANCELLED',finished_at=now() WHERE id=$1")
        .bind(cancelled.id)
        .execute(&pool)
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(3), cancelled.revoked(&pool))
        .await
        .unwrap();
    cancelled.finish(&pool, true).await.unwrap();
    let status: String = sqlx::query_scalar("SELECT status FROM voice_sessions WHERE id=$1")
        .bind(cancelled.id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(status, "CANCELLED");
    drop(cancelled);

    // An abandoned start retains an ACTIVE row, but no advisory audio owner.
    let abandoned: Uuid = sqlx::query_scalar(
        "INSERT INTO voice_sessions(id,messenger_room_id,created_by,requester_user_id,started_at)
         VALUES(gen_random_uuid(),$1,$2,$2,now()) RETURNING id",
    )
    .bind(room)
    .bind(viewer)
    .fetch_one(&pool)
    .await
    .unwrap();
    let mut next = open(viewer).await.unwrap();
    assert_ne!(next.id, abandoned);
    assert!(ownership::audio_stopped(&pool, abandoned).await.unwrap());
    sqlx::query("DELETE FROM role_privileges WHERE role_id=$1")
        .bind(role)
        .execute(&pool)
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), next.revoked(&pool))
        .await
        .unwrap();
    next.finish(&pool, true).await.unwrap();
    let status: String = sqlx::query_scalar("SELECT status FROM voice_sessions WHERE id=$1")
        .bind(next.id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(status, "ERROR");
    assert_eq!(
        open(viewer).await.err().unwrap().into_response().status(),
        StatusCode::FORBIDDEN
    );
}
