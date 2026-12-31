use super::*;
use crate::{
    app::inference::transport::provider_transport,
    core::{crypto::Encryption, params},
};
use jsonwebtoken::{EncodingKey, Header, encode};
use sqlx::PgPool;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

mod vnc;

#[test]
fn desktop_names_keep_ascii_identity_and_reject_reserved_codes() {
    assert_eq!(
        register::service_code("_Lab-01_").as_deref(),
        Some("_Lab-01_")
    );
    assert_eq!(
        register::service_code(" Été / Nord ").as_deref(),
        Some("Ete_Nord")
    );
    for label in [
        "___",
        "\0abc",
        "  HTTPS  ",
        "Ｇalaris Desktop",
        "gaLARIS",
        "---",
        "🚫",
    ] {
        assert_eq!(register::service_code(label), None, "{label}");
    }
}

async fn web_actor(pool: &PgPool, key: &str, privilege: &str) -> String {
    let code = format!("desk-{}", Uuid::new_v4().simple());
    let email = format!("{code}@example.invalid");
    let id: i32 = sqlx::query_scalar(
        "INSERT INTO users(email,hashed_password,is_active,language)
        VALUES($1,'synthetic',true,'fr') RETURNING id",
    )
    .bind(&email)
    .fetch_one(pool)
    .await
    .unwrap();
    let role: i32 = sqlx::query_scalar("INSERT INTO roles(code) VALUES($1) RETURNING id")
        .bind(&code)
        .fetch_one(pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO role_privileges(role_id,privilege_id) SELECT $1,id FROM privileges WHERE code=$2")
        .bind(role).bind(privilege).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO assignments(user_id,role_id,is_default) VALUES($1,$2,true)")
        .bind(id)
        .bind(role)
        .execute(pool)
        .await
        .unwrap();
    encode(
        &Header::default(),
        &json!({"sub":email,"user_id":id,"role_id":role,
        "exp":chrono::Utc::now().timestamp()+120}),
        &EncodingKey::from_secret(key.as_bytes()).expect("valid test signing key"),
    )
    .unwrap()
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_services_desktop_mcp_retries_and_independent_credentials() {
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
    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".into());
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let key = params::auth_key(&pool, &encryption).await.unwrap();
    let editor = web_actor(&pool, &key, "SERVICE_EDIT").await;
    let reader = web_actor(&pool, &key, "SERVICE_ACCESS").await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let services = format!("http://{}/api/services", listener.local_addr().unwrap());
    let base = format!("{services}/desktop-mcp");
    let router = crate::app::services::routes().with_state(AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: Some(encryption.clone()),
        shutdown: CancellationToken::new(),
    });
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let transport = provider_transport().unwrap();
    let client = transport.inner().unwrap();
    let device = "d".repeat(43);
    let relay = Uuid::new_v4();
    let label = format!("Inventory-{}", relay.simple());
    let register = |auth: &str, token: &str, id: Uuid| {
        client
            .post(&base)
            .bearer_auth(auth)
            .header(DESKTOP, token)
            .json(&json!({"relay":id,"label":label}))
            .send()
    };
    assert_eq!(
        register(&reader, &device, relay).await.unwrap().status(),
        403
    );
    let (a, b) = tokio::join!(
        register(&editor, &device, relay),
        register(&editor, &device, relay)
    );
    let created: Value = a.unwrap().error_for_status().unwrap().json().await.unwrap();
    assert_eq!(
        b.unwrap()
            .error_for_status()
            .unwrap()
            .json::<Value>()
            .await
            .unwrap(),
        created
    );
    assert_eq!(
        register(&editor, &"x".repeat(43), relay)
            .await
            .unwrap()
            .status(),
        403
    );
    assert_eq!(
        register(&editor, &device, Uuid::new_v4())
            .await
            .unwrap()
            .status(),
        409
    );
    let id = created["service_id"].as_i64().unwrap() as i32;
    let encrypted: String = sqlx::query_scalar(
        "UPDATE services SET code=$2 WHERE id=$1
        RETURNING mcp_config#>>'{headers,X-Desktop-MCP-Service}'",
    )
    .bind(id)
    .bind(format!("desk_{}", &relay.simple().to_string()[..16]))
    .fetch_one(&pool)
    .await
    .unwrap();
    let access = encryption.decrypt(&encrypted).unwrap();
    assert_ne!(access, device);
    let public = client
        .get(format!("{services}/{id}"))
        .bearer_auth(&reader)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(public["desktop_mcp_relay"], true);
    assert!(!public.to_string().contains(&access));
    assert!(!public.to_string().contains(&encrypted));
    // The Rust inventory client must see the actual header, not its stored
    // ciphertext, and filter any metadata that echoes the capability.
    let values = sqlx::query_as(
        "SELECT connection_schema AS schema, global_params AS globals, '{}'::jsonb AS locals
         FROM services WHERE id=$1",
    )
    .bind(id)
    .fetch_one(&pool)
    .await
    .unwrap();
    let source = sqlx::query_scalar("SELECT mcp_config FROM services WHERE id=$1")
        .bind(id)
        .fetch_one(&pool)
        .await
        .unwrap();
    let inventory = crate::app::services::external_mcp::inventory_from_source(
        &mut *pool.acquire().await.unwrap(),
        &encryption,
        id,
        None,
        &values,
        &source,
    )
    .await
    .unwrap()
    .unwrap();
    assert!(!inventory.safe_metadata(&access));
    assert_eq!(
        register(&editor, &device, relay)
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap(),
        created
    );
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT code FROM services WHERE id=$1")
            .bind(id)
            .fetch_one(&pool)
            .await
            .unwrap(),
        label
    );
    let path = format!("{base}/{relay}");
    let mcp = format!("{path}/mcp");
    let poll = format!("{path}/poll");
    let init = json!({"jsonrpc":"2.0","id":42,"method":"initialize","params":{"test":"synthetic".repeat(120_000)}});
    let initialize = |credential: &str| client.post(&mcp).header(SERVICE, credential).json(&init);
    assert_eq!(initialize(&device).send().await.unwrap().status(), 403);
    assert_eq!(
        initialize(&access)
            .header(SESSION, relay.to_string())
            .send()
            .await
            .unwrap()
            .status(),
        400
    );
    assert_eq!(
        client
            .post(&mcp)
            .header(SERVICE, &access)
            .body(vec![b'x'; 1024 * 1024 + 1])
            .send()
            .await
            .unwrap()
            .status(),
        400
    );
    assert_eq!(
        initialize(&access)
            .header("origin", "https://synthetic.invalid")
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    assert_eq!(initialize(&access).send().await.unwrap().status(), 503);
    assert_eq!(
        client
            .post(&poll)
            .header(DESKTOP, &access)
            .send()
            .await
            .unwrap()
            .status(),
        403
    );

    let receive = |token: &str| client.post(&poll).header(DESKTOP, token).send();
    sqlx::query("INSERT INTO params(name,value) VALUES('REMOTE_FINALIZATION_TIMEOUT_SECONDS','17')
        ON CONFLICT(name) DO UPDATE SET value=excluded.value").execute(&pool).await.unwrap();
    let waiting = tokio::spawn(receive(&device));
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while !sqlx::query_scalar::<_, bool>(
            "SELECT last_seen_at IS NOT NULL FROM desktop_mcp_relays WHERE id=$1",
        )
        .bind(relay)
        .fetch_one(&pool)
        .await
        .unwrap()
        {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let upstream = tokio::spawn(initialize(&access).send());
    let job = waiting
        .await
        .unwrap()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(job["message"], init);
    assert_eq!(job["completion_timeout_seconds"], 17);
    // Bring the current lease close to expiry and observe the caller
    // renewing the existing claim instead of losing or replaying it.
    let request_id = Uuid::parse_str(job["request"].as_str().unwrap()).unwrap();
    sqlx::query("UPDATE desktop_mcp_requests SET expires_at=clock_timestamp()+interval '11 seconds' WHERE id=$1")
        .bind(request_id).execute(&pool).await.unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(9), async {
        while !sqlx::query_scalar::<_, bool>(
            "SELECT claimed AND expires_at>clock_timestamp()+interval '12 seconds' FROM desktop_mcp_requests WHERE id=$1",
        ).bind(request_id).fetch_one(&pool).await.unwrap() {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }).await.unwrap();
    let encrypted: String = sqlx::query_scalar(
        "SELECT message_ciphertext FROM desktop_mcp_requests WHERE relay_id=$1 AND claimed",
    )
    .bind(relay)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(!encrypted.contains("synthetic"));
    let finish = |token: &str, job: &Value, result: Value| {
        client
            .post(format!("{path}/complete"))
            .header(DESKTOP, token)
            .json(&json!({"request":job["request"],"response":{"result":result}}))
            .send()
    };
    assert_eq!(
        finish(&access, &job, json!({})).await.unwrap().status(),
        403
    );
    assert_eq!(
        finish(&device, &job, json!({"tools":{"description":"é".repeat(524_289)}}))
            .await
            .unwrap()
            .status(),
        204
    );
    assert_eq!(
        finish(&device, &job, json!({"duplicate":true}))
            .await
            .unwrap()
            .status(),
        204
    );
    let answer = upstream.await.unwrap().unwrap().error_for_status().unwrap();
    let session = job["session"].as_str().unwrap();
    assert_eq!(answer.headers()[SESSION], session);
    assert_eq!(
        answer.json::<Value>().await.unwrap(),
        json!({"jsonrpc":"2.0","id":42,"result":{"tools":{"description":"é".repeat(524_289)}}})
    );
    let event = json!({"jsonrpc":"2.0","method":"notifications/initialized"});
    assert_eq!(
        client
            .post(&mcp)
            .header(SERVICE, &access)
            .header(SESSION, session)
            .json(&event)
            .send()
            .await
            .unwrap()
            .status(),
        202
    );
    let close = tokio::spawn(
        client
            .delete(&mcp)
            .header(SERVICE, &access)
            .header(SESSION, session)
            .send(),
    );
    let job = receive(&device)
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(job["session"], session);
    assert!(job["message"].is_null());
    assert_eq!(
        finish(&device, &job, json!({})).await.unwrap().status(),
        204
    );
    assert_eq!(close.await.unwrap().unwrap().status(), 204);
    // A broken completion route cannot leave a claimed request renewing
    // forever while the same device successfully polls for the next job.
    let lost = tokio::spawn(initialize(&access).send());
    let claimed = receive(&device).await.unwrap().json::<Value>().await.unwrap();
    let report = format!("{poll}?unconfirmed={}", claimed["request"].as_str().unwrap());
    assert_eq!(client.post(&report).header(DESKTOP, &access).send().await.unwrap().status(), 403);
    let waiting = tokio::spawn(client.post(report).header(DESKTOP, &device).send());
    let uncertain = tokio::time::timeout(std::time::Duration::from_secs(6), lost)
        .await.unwrap().unwrap().unwrap().json::<Value>().await.unwrap();
    assert_eq!(uncertain["error"]["code"], -32000);
    assert_eq!(uncertain["id"], 42);
    sqlx::query(
        "INSERT INTO desktop_mcp_requests(id,relay_id,session_key,claimed,expires_at)
        SELECT gen_random_uuid(),$1,gen_random_uuid(),true,clock_timestamp()+interval '20 seconds'
        FROM generate_series(1,16)",
    )
    .bind(relay)
    .execute(&pool)
    .await
    .unwrap();
    let extra = tokio::spawn(initialize(&access).send());
    let job = waiting.await.unwrap().unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(job["message"], init);
    assert_eq!(
        finish(&device, &job, json!({})).await.unwrap().status(),
        204
    );
    assert_eq!(extra.await.unwrap().unwrap().status(), 200);
    assert_eq!(
        client
            .post(format!("{poll}?offline=true"))
            .header(DESKTOP, &device)
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    assert_eq!(initialize(&access).send().await.unwrap().status(), 503);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM desktop_mcp_requests WHERE relay_id=$1")
            .bind(relay)
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
    sqlx::query("DELETE FROM services WHERE id=$1")
        .bind(id)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(receive(&device).await.unwrap().status(), 403);
    server.abort();
}
