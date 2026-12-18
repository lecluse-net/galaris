use std::sync::Arc;

use jsonwebtoken::{EncodingKey, Header, encode};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

use super::*;
use crate::core::{database, params::crypto::Encryption, settings::Settings};

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_auth_session_reads_recheck_credentials() -> Result<(), Box<dyn std::error::Error>> {
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let master = std::env::var("ENCRYPTION_MASTER_KEY")?;
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let key = params::auth_key(&pool, &encryption).await?;
    let email = format!("read-{}@example.com", Uuid::new_v4());
    let id: i32 = sqlx::query_scalar(
        "INSERT INTO users(email,hashed_password,is_active,language,created_at)
         VALUES($1,'unused',true,'fr','2026-02-01T10:00:00.123000Z') RETURNING id",
    )
    .bind(&email)
    .fetch_one(&pool)
    .await?;
    let family = Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO user_refresh_sessions(user_id,family_id,token_hash,expires_at)
         VALUES($1,$2,$3,now()+interval '1 hour')",
    )
    .bind(id)
    .bind(&family)
    .bind(hex::encode(Sha256::digest(family.as_bytes())))
    .execute(&pool)
    .await?;
    let api = format!("ut_{}", Uuid::new_v4());
    sqlx::query(
        "INSERT INTO user_tokens(user_id,token_encrypted,token_hash,enabled) VALUES($1,'unused',$2,true)",
    )
    .bind(id)
    .bind(hex::encode(Sha256::digest(api.as_bytes())))
    .execute(&pool)
    .await?;
    let state = AppState {
        pool: pool.clone(),
        encryption: Some(encryption),
        secure_cookies: false,
        shutdown: CancellationToken::new(),
    };
    let app = routes()
        .merge(accounts::directory_routes())
        .merge(crate::core::authorize::read_routes())
        .with_state(state.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let origin = format!("http://{}", listener.local_addr()?);
    let base = format!("{origin}/api/auth");
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let _ = rustls::crypto::ring::default_provider().install_default();
    let client = reqwest::Client::builder().no_proxy().build()?;
    let status = client.get(format!("{base}/registration-status")).send().await?;
    assert_eq!(status.headers()[header::CACHE_CONTROL], "no-store");
    assert_eq!(
        status.error_for_status()?.json::<Value>().await?,
        json!({
            "registration_open":accounts::public_signup(&pool).await?, "initial_admin_required":false
        })
    );

    let now = Utc::now().timestamp();
    let sign = |extra: Value| {
        let mut claims = json!({"sub":email,"user_id":id,"exp":now+120});
        claims
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        encode(
            &Header::default(),
            &claims,
            &EncodingKey::from_secret(key.as_bytes()),
        )
        .unwrap()
    };
    let legacy = sign(json!({}));
    let browser = sign(json!({"session_family":family,"iat":now,"auth_version":0}));
    let me = |token: &str| client.get(format!("{base}/me")).bearer_auth(token);
    let expected = json!({
        "id":id, "email":email, "display_name":null, "language":"fr",
        "document_open_mode":"split", "document_library_mode":"folders",
        "is_active":true, "invitation_pending":false, "avatar_url":null,
        "created_at":"2026-02-01T10:00:00.123000Z"
    });
    for token in [&legacy, &browser, &api, &browser] {
        assert_eq!(
            me(token)
                .send()
                .await?
                .error_for_status()?
                .json::<Value>()
                .await?,
            expected
        );
    }
    for extra in [
        json!({"iat":now+60}),
        json!({"exp":now}),
        json!({"session_family":123}),
        json!({"session_family":"missing"}),
        json!({"sub":"mismatch@example.com"}),
    ] {
        let denied = me(&sign(extra)).send().await?;
        assert_eq!(denied.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(denied.headers()[header::WWW_AUTHENTICATE], "Bearer");
    }
    let privileges = format!("{origin}/api/authorize/my-privileges");
    let role: i32 = sqlx::query_scalar(
        "INSERT INTO assignments (user_id,role_id,is_default)
         SELECT $1,id,true FROM roles WHERE code='admin' RETURNING role_id",
    )
    .bind(id)
    .fetch_one(&pool)
    .await?;
    let assigned = sign(json!({"role_id":role, "session_family":family}));
    let grants = |token: &str| client.get(&privileges).bearer_auth(token);
    for token in [&api, &legacy] {
        assert!(
            grants(token)
                .send()
                .await?
                .error_for_status()?
                .json::<Vec<String>>()
                .await?
                .is_empty()
        );
    }
    let codes = grants(&assigned)
        .send()
        .await?
        .error_for_status()?
        .json::<Vec<String>>()
        .await?;
    assert!(codes.iter().any(|code| code == "READ_USER"));
    let users = |path: &str| {
        client
            .get(format!("{base}/users{path}"))
            .header(header::ACCEPT_LANGUAGE, "en")
            .bearer_auth(&assigned)
    };
    let page = users(&format!(
        "?search={email}&include_access=1&is_active=True&limit=500"
    ))
    .send()
    .await?
    .error_for_status()?;
    assert_eq!(page.headers()["x-total-count"], "1");
    let page = page.json::<Value>().await?;
    assert_eq!(page[0]["id"], id);
    assert_eq!(page[0]["assignments"][0]["id"], role);
    assert_eq!(page[0]["teams"], json!([]));
    assert_eq!(
        users(&format!("/{id}"))
            .send()
            .await?
            .error_for_status()?
            .json::<Value>()
            .await?,
        expected
    );
    for query in [
        "?limit=501",
        "?sort_by=unknown",
        "?is_active=unknown",
        "?skip=bad",
    ] {
        assert_eq!(
            users(query).send().await?.status(),
            StatusCode::UNPROCESSABLE_ENTITY
        );
    }
    // A signed token naming a role cannot restore a revoked assignment.
    sqlx::query("UPDATE assignments SET deleted_at=now() WHERE user_id=$1")
        .bind(id)
        .execute(&pool)
        .await?;
    for path in [String::new(), format!("/{id}")] {
        let response = users(&path).send().await?;
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        assert!(
            response.json::<Value>().await?["detail"]
                .as_str()
                .unwrap()
                .starts_with("Privilège manquant")
        );
    }
    assert!(
        grants(&assigned)
            .send()
            .await?
            .error_for_status()?
            .json::<Vec<String>>()
            .await?
            .is_empty()
    );
    sqlx::query("DELETE FROM assignments WHERE user_id=$1")
        .bind(id)
        .execute(&pool)
        .await?;

    let tokens = format!("{base}/me/tokens");
    let created = client
        .post(&tokens)
        .bearer_auth(&browser)
        .json(&json!({"label":"secondary"}))
        .send()
        .await?
        .error_for_status()?
        .json::<Value>()
        .await?;
    let plain = created["token"].as_str().unwrap();
    let item = format!("{tokens}/{}", created["id"]);
    assert_eq!(me(plain).send().await?.status(), StatusCode::OK);
    for operation in [
        client.get(format!("{tokens}?web_session_user_id={id}")),
        client
            .post(format!("{tokens}?web_session_user_id={id}"))
            .json(&json!({})),
        client
            .put(format!("{item}?web_session_user_id={id}"))
            .json(&json!({"enabled":false})),
        client.delete(format!("{item}?web_session_user_id={id}")),
    ] {
        let reply = operation.bearer_auth(plain).send().await?;
        assert_eq!(reply.status(), StatusCode::FORBIDDEN);
    }
    let listing = client
        .get(&tokens)
        .bearer_auth(&browser)
        .send()
        .await?
        .error_for_status()?;
    assert_eq!(listing.headers()[header::CACHE_CONTROL], "no-store");
    let rows = listing.json::<Vec<Value>>().await?;
    let row = rows.iter().find(|row| row["id"] == created["id"]).unwrap();
    assert_eq!(
        row["token"],
        format!("{}...{}", &plain[..8], &plain[plain.len() - 8..])
    );
    assert_eq!(row["enabled"], true);
    let updated = client
        .put(&item)
        .bearer_auth(&browser)
        .json(&json!({"enabled":false}))
        .send()
        .await?
        .error_for_status()?
        .json::<Value>()
        .await?;
    assert_eq!(updated["token"], row["token"]);
    assert_eq!(me(plain).send().await?.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        client.delete(&item).bearer_auth(&browser).send().await?.status(),
        StatusCode::NO_CONTENT
    );

    let help = format!("{base}/me/help-dismissals");
    let acknowledge = |key: &str| client.put(format!("{help}/{key}?user_id=0"));
    for request in [client.get(&help), acknowledge("agents")] {
        assert_eq!(
            request.try_clone().unwrap().send().await?.status(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            request.bearer_auth(&api).send().await?.status(),
            StatusCode::FORBIDDEN
        );
    }
    for key in ["agents", "a.b_2-7", "agents"] {
        let reply = acknowledge(key).bearer_auth(&browser).send().await?;
        assert_eq!(reply.status(), StatusCode::NO_CONTENT);
        assert!(reply.bytes().await?.is_empty());
    }
    for key in ["Capital", "invalid%20key", &"x".repeat(101)] {
        let denied = acknowledge(key).bearer_auth(&browser).send().await?;
        assert_eq!(denied.status(), StatusCode::UNPROCESSABLE_ENTITY);
        let body = denied.json::<Value>().await?;
        assert_eq!(body["detail"][0]["loc"], json!(["path", "help_key"]));
        assert!(body["detail"][0].get("input").is_none());
    }
    let listed = client.get(&help).bearer_auth(&legacy).send().await?;
    assert_eq!(listed.headers()[header::CACHE_CONTROL], "no-store");
    assert_eq!(listed.json::<Value>().await?, json!(["a.b_2-7", "agents"]));

    // An execution can keep an authenticated actor across several reads.
    // Verify that each new transaction sees the same revocations as HTTP.
    let headers = HeaderMap::new();
    let web_actor = Actor::authenticate(&state, &headers, &browser)
        .await
        .unwrap();
    let legacy_actor = Actor::authenticate(&state, &headers, &legacy)
        .await
        .unwrap();
    let api_actor = Actor::authenticate(&state, &headers, &api).await.unwrap();
    let recheck = async |actor: &Actor, token: &str, expected: StatusCode| {
        assert_eq!(me(token).send().await.unwrap().status(), expected);
        let mut tx = pool.begin().await.unwrap();
        let result = actor.lock_shared_identity(&mut tx, &headers).await;
        tx.commit().await.unwrap();
        assert_eq!(
            result.map_or_else(|e| e.status(), |_| StatusCode::OK),
            expected
        );
    };
    recheck(&web_actor, &browser, StatusCode::OK).await;

    // A replacement token in the same family keeps the browser authorized.
    sqlx::query("UPDATE user_refresh_sessions SET revoked_at=now() WHERE user_id=$1")
        .bind(id)
        .execute(&pool)
        .await?;
    recheck(&web_actor, &browser, StatusCode::UNAUTHORIZED).await;
    sqlx::query(
        "INSERT INTO user_refresh_sessions(user_id,family_id,token_hash,expires_at)
         VALUES($1,$2,$3,now()+interval '1 hour')",
    )
    .bind(id)
    .bind(&family)
    .bind(hex::encode(Sha256::digest(Uuid::new_v4().as_bytes())))
    .execute(&pool)
    .await?;
    recheck(&web_actor, &browser, StatusCode::OK).await;
    sqlx::query("UPDATE user_refresh_sessions SET expires_at=now() WHERE user_id=$1")
        .bind(id)
        .execute(&pool)
        .await?;
    recheck(&web_actor, &browser, StatusCode::UNAUTHORIZED).await;
    recheck(&legacy_actor, &legacy, StatusCode::OK).await;
    sqlx::query("UPDATE users SET auth_version=auth_version+1 WHERE id=$1")
        .bind(id)
        .execute(&pool)
        .await?;
    recheck(&legacy_actor, &legacy, StatusCode::UNAUTHORIZED).await;
    recheck(&api_actor, &api, StatusCode::OK).await;
    sqlx::query("UPDATE user_tokens SET enabled=false WHERE user_id=$1")
        .bind(id)
        .execute(&pool)
        .await?;
    recheck(&api_actor, &api, StatusCode::UNAUTHORIZED).await;
    server.abort();
    sqlx::query("DELETE FROM user_tokens WHERE user_id=$1")
        .bind(id)
        .execute(&pool)
        .await?;
    sqlx::query("DELETE FROM users WHERE id=$1")
        .bind(id)
        .execute(&pool)
        .await?;
    Ok(())
}
