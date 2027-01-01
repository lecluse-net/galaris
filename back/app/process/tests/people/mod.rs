use super::*;
use serde_json::{Value, json};
use uuid::Uuid;
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_process_people_follow_management_roles_and_direct_rooms() {
    crate::subscribe_process_events();
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test"
    );
    let code = format!("people-{}", Uuid::new_v4().simple());
    let token = format!("ut_{}", Uuid::new_v4().simple());
    let (owner, role, agent): (i32, i32, i32) = sqlx::query_as(
        "WITH usr AS (INSERT INTO users(email,hashed_password,is_active,display_name)
           VALUES ($1,'synthetic',true,'Synthetic participant') RETURNING id),
         membership AS (INSERT INTO roles(code) VALUES ($2) RETURNING id),
         rights AS (INSERT INTO role_privileges(role_id,privilege_id)
           SELECT m.id,p.id FROM membership m CROSS JOIN privileges p WHERE p.code='PROCESS_EDIT'),
         assignment AS (INSERT INTO assignments(user_id,role_id,is_default)
           SELECT u.id,m.id,true FROM usr u CROSS JOIN membership m),
         credential AS (INSERT INTO user_tokens(user_id,token_encrypted,token_hash,enabled)
           SELECT id,'synthetic',$3,true FROM usr),
         title AS (INSERT INTO titles(label,gender) VALUES ('Synthetic','N') RETURNING id),
         owned AS (INSERT INTO agents(user_id,title_id,code,first_name,last_name)
           SELECT usr.id,title.id,$2,'Synthetic','Process' FROM usr,title RETURNING id)
         SELECT usr.id,membership.id,owned.id FROM usr,membership,owned",
    )
    .bind(format!("{code}@example.invalid"))
    .bind(code)
    .bind(hex::encode(Sha256::digest(token.as_bytes())))
    .fetch_one(&pool).await.unwrap();
    sqlx::query(
        "INSERT INTO services(code,label,description,connection_schema,messenger_config)
         VALUES ('chat','Chat','','{}',$1) ON CONFLICT(code) DO NOTHING",
    )
    .bind(json!({"service":"internal","settings":{},"param_map":{}}))
    .execute(&pool)
    .await
    .unwrap();
    let connection: i32 = sqlx::query_scalar(
        "INSERT INTO connections(service_id,agent_id,active)
         SELECT id,$1,true FROM services WHERE code='chat' RETURNING id",
    )
    .bind(agent)
    .fetch_one(&pool)
    .await
    .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let router = crate::app::process::routes().with_state(AppState {
        pool: pool.clone(),
        encryption: None,
        secure_cookies: false,
        shutdown: CancellationToken::new(),
    });
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    crate::core::tls::install_default();
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(std::time::Duration::from_secs(8))
        .build()
        .unwrap();
    let get = |path: &str| {
        client
            .get(format!("{base}/api/{path}"))
            .bearer_auth(&token)
            .send()
    };
    let agents = "processes/internal/agents";
    let humans = format!("processes/internal/humans?agent_id={agent}");
    assert_eq!(
        get(agents).await.unwrap().json::<Value>().await.unwrap(),
        json!([{"id":agent,"label":"Synthetic Process","has_avatar":false}])
    );
    assert_eq!(
        get("processes/internal/humans").await.unwrap().status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        get("processes/internal/humans?agent_id=2147483647")
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        get(&humans).await.unwrap().json::<Value>().await.unwrap(),
        json!([])
    );
    sqlx::query(
        "WITH room AS (
             INSERT INTO messenger_rooms(id,connection_id,external_id,label,kind,conversation_type)
             VALUES($1,$2,'synthetic','Synthetic','direct','text') RETURNING id)
         INSERT INTO messenger_room_users(room_id,user_id)
         SELECT room.id,m.id FROM room, messenger_users m JOIN connections c ON c.service_id=m.service_id
         WHERE c.id=$2 AND m.galaris_user_id=$3",
    )
    .bind(Uuid::new_v4()).bind(connection).bind(owner).execute(&pool).await.unwrap();
    assert_eq!(
        get(&humans).await.unwrap().json::<Value>().await.unwrap(),
        json!([{"id":owner,"label":"Synthetic participant"}])
    );
    sqlx::query("UPDATE role_privileges SET privilege_id=(SELECT id FROM privileges WHERE code='PROCESS_LAUNCH') WHERE role_id=$1")
        .bind(role).execute(&pool).await.unwrap();
    assert_eq!(get(agents).await.unwrap().status(), StatusCode::OK);
    assert_eq!(get(&humans).await.unwrap().status(), StatusCode::FORBIDDEN);
    server.abort();
}
