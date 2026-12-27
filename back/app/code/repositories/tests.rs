use super::*;
mod room;
use crate::core::{
    database,
    params::{self, crypto::Encryption},
    settings::Settings,
};
use chrono::Utc;
use jsonwebtoken::{EncodingKey, Header, encode};
use serde_json::{Value, json};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

#[test]
fn repository_uri_accepts_long_relative_paths_and_rejects_escape() {
    let path = "src/".repeat(1_025) + "repo";
    assert_eq!(console_directory(&format!("console://{path}/")), Some(path));
    assert!(console_directory("console://nested/%2e%2e/security").is_none());
    assert!(console_directory("console://user@elsewhere/path").is_none());
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_code_http_room_history_and_direct_reads_recheck_access()
-> Result<(), Box<dyn std::error::Error>> {
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let nonce = Uuid::new_v4().simple().to_string();
    let email = format!("code-{nonce}@example.invalid");
    let room = Uuid::new_v4();
    let mut tx = pool.begin().await?;
    let (user, role, agent, connection): (i32, i32, i32, i32) = sqlx::query_as(
        "WITH owner AS (
           INSERT INTO users(email,hashed_password,is_active) VALUES($1,'unused',true) RETURNING id
         ), r AS (
           INSERT INTO roles(code) VALUES($2) RETURNING id
         ), assigned AS (
           INSERT INTO assignments(user_id,role_id,is_default) SELECT owner.id,r.id,true FROM owner,r
         ), allowed AS (
           INSERT INTO role_privileges(role_id,privilege_id)
           SELECT r.id,p.id FROM r,privileges p WHERE p.code='CODE_ACCESS'
         ), t AS (
           INSERT INTO titles(label,gender) VALUES($2,'N') RETURNING id
         ), a AS (
           INSERT INTO agents(code,user_id,title_id,first_name,last_name)
           SELECT $2,owner.id,t.id,'Test','Code' FROM owner,t RETURNING id,user_id
         ), s AS (
           INSERT INTO services(code,label,description,connection_schema)
           VALUES($2,$2,'Synthetic','{}') RETURNING id
         ), c AS (
           INSERT INTO connections(service_id,agent_id,active) SELECT s.id,a.id,true FROM s,a RETURNING id
         ), room AS (
           INSERT INTO messenger_rooms(id,connection_id,external_id,label,kind,conversation_type)
           SELECT $3,c.id,$2,'Synthetic','direct','text' FROM c
         )
         SELECT a.user_id,r.id,a.id,c.id FROM a,r,c",
    )
    .bind(&email)
    .bind(format!("code-{nonce}"))
    .bind(room)
    .fetch_one(&mut *tx)
    .await?;
    // Both accessible repositories must appear even if 49 inaccessible
    // entries separate them. Revocation must hide only the affected item.
    let workspace: Uuid = sqlx::query_scalar(
        "WITH w AS (
           INSERT INTO code_workspaces(id,connection_id,agent_id,owner_user_id,label,
                     root,home,git_paths,generation,connection_fingerprint)
           SELECT gen_random_uuid(),$1,$2,$3,'Project','/home/test/team/'||i,
                  '/home/test','[]',i::text,'test' FROM generate_series(1,51) AS i
           RETURNING id,generation
         ), linked AS (
           INSERT INTO code_conversation_links(id,workspace_id,room_id,requested_at)
           SELECT gen_random_uuid(),id,$4,now()-generation::int*interval '1 minute' FROM w
         ), granted AS (
           INSERT INTO code_grants(id,workspace_id,user_id,mode)
           SELECT gen_random_uuid(),id,$3,'read' FROM w WHERE generation IN ('1','51')
         )
         SELECT id FROM w WHERE generation='1'",
    )
    .bind(connection)
    .bind(agent)
    .bind(user)
    .bind(room)
    .fetch_one(&mut *tx)
    .await?;
    let session = Uuid::new_v4();
    sqlx::query("INSERT INTO user_refresh_sessions(user_id,family_id,token_hash,expires_at)
                 VALUES($1,$2,$3,now()+interval '10 minutes')")
        .bind(user).bind(&nonce).bind(nonce.repeat(2)).execute(&mut *tx).await?;
    sqlx::query("INSERT INTO code_sessions(id,workspace_id,user_id,role_id,role_bound,session_family,
                 auth_version,mode,state,expires_at)
                 VALUES($1,$2,$3,$4,true,$5,0,'read','opening',now()+interval '1 minute')")
        .bind(session).bind(workspace).bind(user).bind(role).bind(&nonce).execute(&mut *tx).await?;
    tx.commit().await?;
    crate::app::code::editor::tests::exercise_ticket(&pool, session).await?;

    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".to_owned());
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false)?);
    let key = params::auth_key(&pool, &encryption).await?;
    let token = encode(
        &Header::default(),
        &json!({"sub":email,"user_id":user,"session_family":nonce,"role_id":role,"exp":Utc::now().timestamp()+180}),
        &EncodingKey::from_secret(key.as_bytes()).expect("valid test signing key"),
    )?;
    let state = AppState {
        pool: pool.clone(),
        encryption: Some(encryption),
        shutdown: CancellationToken::new(),
        secure_cookies: false,
    };
    let app = routes()
        .merge(crate::app::code::launch_routes("https://example.invalid".into(), false))
        .with_state(state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}/api/code", listener.local_addr()?);
    let server = tokio::spawn(async move { axum::serve(listener, app).await });
    crate::core::tls::install_default();
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(std::time::Duration::from_secs(8))
        .build()?;
    let list = || client.get(format!("{base}/rooms/{room}")).bearer_auth(&token);
    let read = || client.get(format!("{base}/workspaces/{workspace}")).bearer_auth(&token);
    let expected = json!({
        "id":workspace, "uri":format!("galaris://code/{workspace}"),
        "label":"team/1", "mode":"read"
    });
    let detail = read().send().await?.error_for_status()?.bytes().await?;
    assert_eq!(serde_json::from_slice::<Value>(&detail)?, expected);
    let rows = list().send().await?.error_for_status()?.bytes().await?;
    let oldest: Uuid = sqlx::query_scalar(
        "SELECT id FROM code_workspaces WHERE connection_id=$1 AND generation='51'",
    )
    .bind(connection)
    .fetch_one(&pool)
    .await?;
    let earlier = json!({
        "id":oldest, "uri":format!("galaris://code/{oldest}"), "label":"team/51", "mode":"read"
    });
    assert_eq!(
        serde_json::from_slice::<Value>(&rows)?,
        json!([expected, earlier])
    );
    room::exercise(&state, &client, &base, &token, agent, user, room).await?;
    let heartbeat = || client.post(format!("{base}/sessions/{session}/heartbeat")).bearer_auth(&token);
    let resume = || client.post(format!("{base}/sessions/{session}/resume?automatic=true")).bearer_auth(&token);
    let edit = client.post(format!("{base}/workspaces/{workspace}/sessions"))
        .bearer_auth(&token).header("content-type","application/json")
        .body(r#"{"mode":"edit"}"#).send().await?;
    assert_eq!(edit.status(), StatusCode::FORBIDDEN);
    // A valid application login cannot stand in for the scoped IDE cookie.
    // A pending session also cannot be used with an invented cookie.
    for (method, path) in [
        (reqwest::Method::GET, ""),
        (reqwest::Method::HEAD, "workbench.js"),
        (reqwest::Method::POST, "resources"),
        (reqwest::Method::PUT, "assets/file"),
        (reqwest::Method::PATCH, "assets/file"),
        (reqwest::Method::DELETE, "assets/file"),
        (reqwest::Method::OPTIONS, "assets/file"),
    ] {
        let url = format!("{base}/gateway/{session}/editor/{path}");
        let mut request = client.request(method, url)
            .header("host", "example.invalid")
            .header("origin", "https://example.invalid")
            .bearer_auth(&token);
        if !path.is_empty() {
            request = request.header("cookie", "galaris_code=invalid");
        }
        assert_eq!(request.send().await?.status(), StatusCode::FORBIDDEN);
    }
    assert_eq!(heartbeat().send().await?.status(), StatusCode::SERVICE_UNAVAILABLE);
    sqlx::query("UPDATE code_sessions SET state='ready',created_at=now()-interval '25 hours' WHERE id=$1")
        .bind(session).execute(&pool).await?;
    // A terminal heartbeat commits the failure and wakes cleanup even if
    // this instance has not yet observed the original session start.
    use crate::{app::signals, core::websocket::{self, Wakeup}};
    use std::time::Duration;
    let ready = Arc::new(tokio::sync::Notify::new());
    let (_router, _io) = websocket::attach_with_wakeups(
        axum::Router::new(), state.clone(), "https://example.invalid",
        &crate::app::realtime::POLICIES,
        vec![signals::wakeup(), Wakeup::Notice("test.ready", ready.clone())],
    );
    tokio::time::timeout(Duration::from_secs(5), ready.notified()).await?;
    let mut cleanup = signals::EDITOR.clock(Duration::from_secs(10));
    cleanup.tick().await;
    assert_eq!(heartbeat().send().await?.status(), StatusCode::GONE);
    tokio::time::timeout(Duration::from_secs(3), cleanup.tick()).await?;
    let failed: String = sqlx::query_scalar("SELECT state FROM code_sessions WHERE id=$1")
        .bind(session).fetch_one(&pool).await?;
    assert_eq!(failed, "failed");
    let automatic = resume().send().await?;
    assert_eq!(automatic.status(), StatusCode::FORBIDDEN);
    assert!(!automatic.headers().contains_key("set-cookie"));
    // Reconciliation revokes credentials before any external cleanup attempt.
    sqlx::query("UPDATE code_sessions SET cookie_digest='synthetic',ticket_digest='synthetic' WHERE id=$1")
        .bind(session).execute(&pool).await?;
    for rotate in [false, true] {
        let pending = crate::app::code::editor::lifecycle::transition(&state, session, rotate).await.unwrap();
        assert_eq!(pending, Some(connection));
        let revoked: bool = sqlx::query_scalar(
            "SELECT state='closing' AND cookie_digest IS NULL AND ticket_digest IS NULL
             AND reconciled_at IS NOT NULL FROM code_sessions WHERE id=$1",
        ).bind(session).fetch_one(&pool).await?;
        assert!(revoked);
    }
    // The ninth reservation reaches the runtime. Its own unavailability
    // must not be confused with an application-wide session quota.
    let reservations: Vec<Uuid> = sqlx::query_scalar(
        "INSERT INTO public.code_sessions(id,workspace_id,user_id,role_id,role_bound,session_family,
             auth_version,mode,state,expires_at)
         SELECT gen_random_uuid(),w.id,$1,$2,true,$3,0,'read','opening',now()+interval '1 minute'
         FROM public.code_workspaces w WHERE w.connection_id=$4 AND w.id<>$5 LIMIT 8 RETURNING id",
    )
    .bind(user).bind(role).bind(&nonce).bind(connection).bind(workspace).fetch_all(&pool).await?;
    assert_eq!(reservations.len(), 8);
    let ninth = client.post(format!("{base}/workspaces/{workspace}/sessions"))
        .bearer_auth(&token).json(&json!({"mode":"read"})).send().await?;
    assert!(!ninth.status().is_success());
    assert!(!ninth.text().await?.contains("code_editor_busy"));
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM code_sessions WHERE workspace_id=$1 AND state='failed'
         AND cookie_digest IS NULL AND ticket_digest IS NULL)"
        )
        .bind(workspace)
        .fetch_one(&pool)
        .await?
    );
    tokio::time::timeout(Duration::from_secs(3), cleanup.tick()).await?;
    sqlx::query("DELETE FROM public.code_sessions WHERE id=ANY($1)")
        .bind(&reservations).execute(&pool).await?;
    // A failed editor launch on this synthetic non-console account still
    // wakes cleanup. Observe the committed state from a different connection.
    let launch = client.post(format!("{base}/workspaces/{workspace}/sessions"))
        .bearer_auth(&token).header("content-type","application/json")
        .body(r#"{"mode":"read"}"#).send().await?;
    assert!(!launch.status().is_success());
    tokio::time::timeout(Duration::from_secs(3), cleanup.tick()).await?;
    assert!(sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT FROM code_sessions WHERE workspace_id=$1 AND state='failed'
         AND cookie_digest IS NULL AND ticket_digest IS NULL)",
    ).bind(workspace).fetch_one(&pool).await?);
    state.shutdown.cancel();
    sqlx::query("DELETE FROM code_grants WHERE workspace_id=$1")
        .bind(workspace)
        .execute(&pool)
        .await?;
    assert_eq!(read().send().await?.status(), StatusCode::NOT_FOUND);
    let rows = list().send().await?.error_for_status()?.bytes().await?;
    assert_eq!(serde_json::from_slice::<Value>(&rows)?, json!([earlier]));
    sqlx::query("DELETE FROM code_grants WHERE workspace_id=$1")
        .bind(oldest)
        .execute(&pool)
        .await?;
    let rows = list().send().await?.error_for_status()?.bytes().await?;
    assert_eq!(serde_json::from_slice::<Value>(&rows)?, json!([]));
    sqlx::query("DELETE FROM role_privileges WHERE role_id=$1")
        .bind(role)
        .execute(&pool)
        .await?;
    assert_eq!(list().send().await?.status(), StatusCode::FORBIDDEN);
    assert_eq!(read().send().await?.status(), StatusCode::FORBIDDEN);
    server.abort();
    Ok(())
}
