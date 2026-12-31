use crate::core::authorize::ActorGrants as _;
use std::sync::Arc;

use jsonwebtoken::{EncodingKey, Header, encode};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::core::{http::AppState, user::Actor};
use axum::http::{HeaderMap, StatusCode, header};
use crate::core::{authorize, database, crypto::Encryption, params, settings::Settings};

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
    let other_email = format!("other-{}@example.com", Uuid::new_v4());
    let other: i32 = sqlx::query_scalar(
        "INSERT INTO users(email,hashed_password,is_active)
         VALUES($1,'unused',true) RETURNING id",
    )
    .bind(&other_email)
    .fetch_one(&pool)
    .await?;
    let historical = Uuid::new_v4().simple().to_string();
    sqlx::query(
        "INSERT INTO user_tokens(user_id,token_encrypted,token_hash,enabled,label)
         VALUES($1,'unused',$2,true,'legacy access')",
    )
    .bind(other)
    .bind(hex::encode(Sha256::digest(historical.as_bytes())))
    .execute(&pool)
    .await?;
    let state = AppState {
        pool: pool.clone(),
        encryption: Some(encryption),
        secure_cookies: false,
        shutdown: CancellationToken::new(),
    };
    let app = authorize::identity_routes()
        .merge(authorize::directory_routes())
        .merge(crate::core::authorize::read_routes())
        .with_state(state.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let origin = format!("http://{}", listener.local_addr()?);
    let base = format!("{origin}/api/auth");
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    crate::core::tls::install_default();
    let client = reqwest::Client::builder().no_proxy().build()?;
    let status = client.get(format!("{base}/registration-status")).send().await?;
    assert_eq!(status.headers()[header::CACHE_CONTROL], "no-store");
    let signup = params::stored_value_in(&pool, params::ALLOW_USER_REGISTRATION)
        .await?
        .is_some_and(|s| matches!(s.to_ascii_lowercase().as_str(), "true" | "1" | "yes" | "on" | "y" | "t"));
    assert_eq!(
        status.error_for_status()?.json::<Value>().await?,
        json!({
            "registration_open":signup, "initial_admin_required":false
        })
    );

    let now = chrono::Utc::now().timestamp();
    let sign = |extra: Value| {
        let mut claims = json!({"sub":email,"user_id":id,"exp":now+120});
        claims
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        encode(
            &Header::default(),
            &claims,
            &EncodingKey::from_secret(key.as_bytes()).expect("valid test signing key"),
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
    let unassigned = sign(json!({"role_id":i32::MAX, "session_family":family}));
    let expired = sign(json!({"exp":now}));
    let wrong_version = sign(json!({"auth_version":1}));
    let unknown_family = sign(json!({"session_family":"missing"}));
    let other_legacy = sign(json!({"user_id":other,"sub":other_email}));
    let borrowed_family = sign(json!({"user_id":other,"sub":other_email,"session_family":family}));
    let batch = Actor::authenticate_many(
        &state,
        &[
            &assigned, &unassigned, &assigned, &historical, &api, &legacy,
            "mcp_invalid", "ut_missing", &expired, &wrong_version, &unknown_family,
            &borrowed_family, &api, &other_legacy,
        ],
    )
    .await
    .unwrap();
    assert_eq!(batch.len(), 14);
    assert!(batch[6..12].iter().all(Option::is_none));
    let audience = batch[..3].iter().map(|actor| actor.as_ref().unwrap()).collect::<Vec<_>>();
    assert_eq!(audience[0].session_family.as_ref(), Some(&family));
    assert_eq!(audience[1].role_id, Some(i32::MAX));
    assert_eq!(batch[3].as_ref().unwrap().api_token_label.as_deref(), Some("legacy access"));
    assert_eq!(batch[3].as_ref().unwrap().user.id, other);
    assert_eq!(batch[13].as_ref().unwrap().user.id, other);
    let token = batch[4].as_ref().unwrap();
    assert!(!token.web_session);
    assert_eq!(token.user.id, id);
    assert_eq!(batch[12].as_ref().unwrap().api_token_hash, token.api_token_hash);
    assert!(batch[5].as_ref().unwrap().session_family.is_none());
    assert_eq!(
        authorize::check_many(&pool, &audience, &["READ_USER"]).await?,
        [true, false, true]
    );
    let requested = ["READ_USER", "MANAGE_ROLE", "NO_SUCH_PRIVILEGE", "READ_USER"];
    let mut tx = pool.begin().await?;
    let locked = authorize::lock_granted_codes_in(&mut tx, id, Some(role), &requested).await?;
    assert_eq!(locked.len(), 2);
    assert!(locked.contains("READ_USER") && locked.contains("MANAGE_ROLE"));
    assert!(authorize::lock_granted_codes_in(&mut tx, id, Some(i32::MAX), &requested).await?.is_empty());
    let request_headers = HeaderMap::new();
    let scoped = audience[0].lock_grants(
        &mut tx, &request_headers, &["READ_USER"], &["MANAGE_ROLE","NO_SUCH_PRIVILEGE"],
    ).await.unwrap();
    assert_eq!(scoped, locked);
    let denied = audience[0].lock_grants(
        &mut tx, &request_headers, &["NO_SUCH_PRIVILEGE"], &["MANAGE_ROLE"],
    ).await.unwrap_err();
    assert_eq!(denied.status(), StatusCode::FORBIDDEN);
    sqlx::query("UPDATE assignments SET deleted_at=now() WHERE user_id=$1")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    assert!(authorize::granted_codes_in(&mut *tx, audience[0], &requested).await?.is_empty());
    tx.rollback().await?;
    assert_eq!(authorize::granted_codes_in(&pool, audience[0], &requested).await?, locked);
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
    let beyond = users(&format!("?search={email}&include_access=1&role_id={role}&skip=1"))
        .send().await?.error_for_status()?;
    assert_eq!(beyond.headers()["x-total-count"], "1");
    assert_eq!(beyond.json::<Value>().await?, json!([]));
    // Filtering must reach accounts beyond the first 500 rows.
    let prefix = format!("directory-{}-", Uuid::new_v4());
    let inserted = sqlx::query_scalar::<_, i32>(
        "INSERT INTO users(email,hashed_password,is_active)
         SELECT $1::text || lpad(n::text,4,'0') || '@example.invalid','unused',n<>500
         FROM generate_series(0,500) n RETURNING id",
    )
    .bind(&prefix)
    .fetch_all(&pool)
    .await?;
    let large_page = users(&format!("?search={prefix}&limit=501"))
        .send().await?.error_for_status()?.json::<Vec<Value>>().await?;
    assert_eq!(large_page.len(), 501);
    for (suffix, total, expected) in [
        ("&skip=500&limit=500", "501", true),
        ("0500", "1", true),
        ("&is_active=false", "1", true),
        ("&is_active=true&skip=500", "500", false),
    ] {
        let response = users(&format!("?sort_by=email&search={prefix}{suffix}"))
            .send().await?.error_for_status()?;
        assert_eq!(response.headers()["x-total-count"], total);
        let rows = response.json::<Vec<Value>>().await?;
        assert_eq!(rows.len(), usize::from(expected));
        if expected {
            assert_eq!(rows[0]["email"], format!("{prefix}0500@example.invalid"));
            assert_eq!(rows[0]["is_active"], false);
        }
    }
    sqlx::query("DELETE FROM users WHERE id=ANY($1)")
        .bind(&inserted).execute(&pool).await?;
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
        "?limit=0",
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
    assert_eq!(
        authorize::check_many(&pool, &audience, &["READ_USER"]).await?,
        [false, false, false]
    );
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
    let after_logout = Actor::authenticate_many(&state, &[&browser, &api, &legacy, &assigned])
        .await
        .unwrap();
    assert!(after_logout[0].is_none() && after_logout[3].is_none());
    assert!(after_logout[1].is_some() && after_logout[2].is_some());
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
    let mixed: [&str; 6] = [&browser, &api, &legacy, &historical, &api, &other_legacy];
    let remaining = Actor::authenticate_many(&state, &mixed)
        .await
        .unwrap();
    assert_eq!(
        remaining.iter().map(|slot| slot.as_ref().map(|a| a.user.id)).collect::<Vec<_>>(),
        [None, None, None, Some(other), None, Some(other)]
    );
    sqlx::query("UPDATE users SET is_active=false WHERE id=$1")
        .bind(other)
        .execute(&pool)
        .await?;
    let denied = Actor::authenticate_many(&state, &mixed)
        .await
        .unwrap();
    assert!(denied.iter().all(Option::is_none));
    server.abort();
    sqlx::query("DELETE FROM user_tokens WHERE user_id IN ($1,$2)")
        .bind(id)
        .bind(other)
        .execute(&pool)
        .await?;
    sqlx::query("DELETE FROM users WHERE id IN ($1,$2)")
        .bind(id)
        .bind(other)
        .execute(&pool)
        .await?;
    Ok(())
}
