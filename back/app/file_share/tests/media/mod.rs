use super::*;
use crate::{
    app::file_share::{
        downloads::tests::StoreFixture,
        test_support::{agent, user},
    },
    core::crypto::Encryption,
};
use reqwest::Client;
use serde_json::Value;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

#[test]
fn single_range_is_bounded_even_for_large_video_and_hostile_offsets() {
    let size = 3 * 1024 * 1024 * 1024u64;
    assert_eq!(
        normalized("bytes=-2", size).as_deref(),
        Some("bytes=3221225470-3221225471")
    );
    assert_eq!(
        normalized("bytes=1-99999999999999999999", 5).as_deref(),
        Some("bytes=1-4")
    );
    assert_eq!(normalized("bytes=0-", 0), None);
    assert_eq!(
        normalized("bytes=-000000000000000000001", 5).as_deref(),
        Some("bytes=4-4")
    );
    assert_eq!(
        normalized(&format!("bytes=1-{}", "9".repeat(90)), 5).as_deref(),
        Some("bytes=1-4")
    );
    for range in [
        "bytes=0-1,2-3",
        "bytes=-0",
        "bytes=-",
        "bytes=5-3",
        "bytes=5-",
        "bytes= 1-3",
        "bytes=+1-",
        "items=1-2",
    ] {
        assert_eq!(normalized(range, 5), None, "{range}");
    }
}

#[test]
fn media_cookie_is_scoped_to_one_player_and_separate_from_access_tokens() {
    let key = derive(b"synthetic");
    // Independent vector from Python media_access._key, for rolling upgrades.
    assert_eq!(
        key,
        "b33a3e53c545b26fd477ec4efcb39254e070a5fc1e2bb5ca51b324d863094416"
    );
    let id = Uuid::new_v4();
    let issue = |exp| {
        encode(
            &Header::default(),
            &Grant {
                user_id: 1,
                role_id: None,
                auth_version: 0,
                family: "synthetic".into(),
                agent_id: 2,
                uri: format!("file://{}", Uuid::new_v4()),
                management: false,
                aud: id,
                exp,
            },
            &EncodingKey::from_secret(key.as_bytes()).expect("valid test signing key"),
        )
        .unwrap()
    };
    let token = issue(Utc::now().timestamp() + 120);
    assert!(validate(&token, &key, id).is_ok());
    assert!(validate(&token, "synthetic", id).is_err());
    assert!(validate(&token, &key, Uuid::new_v4()).is_err());
    assert!(validate(&issue(Utc::now().timestamp()), &key, id).is_err());
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and a disposable file store"]
async fn postgres_browser_media_rechecks_access_on_every_range()
-> Result<(), Box<dyn std::error::Error>> {
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(5)
        .connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?)
        .await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await?,
        "rust_test"
    );
    let (owner, api_token) = user(&pool, &["FILE_ACCESS"]).await;
    let agent_id = agent(&pool, owner).await;
    let fixture = StoreFixture::new(&pool).await;
    let mut tx = pool.begin().await?;
    let uri = managed::create(
        &mut tx,
        &fixture.0,
        managed::Create {
            id: Uuid::new_v4(),
            agent_id,
            name: "Synthetic.mp4",
            media_type: "video/mp4",
            content: b"0123456789".to_vec(),
        },
    )
    .await
    .unwrap();
    tx.commit().await?;
    let encryption = Arc::new(
        Encryption::from_master_key(Some("synthetic legacy master passphrase 01"), false).unwrap(),
    );
    let signing_key = params::auth_key(&pool, &encryption).await?;
    let (email, role): (String, i32) = sqlx::query_as(
        "SELECT u.email,a.role_id FROM users u JOIN assignments a ON a.user_id=u.id WHERE u.id=$1",
    )
    .bind(owner)
    .fetch_one(&pool)
    .await?;
    let family = Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO user_refresh_sessions(user_id,family_id,token_hash,expires_at)
        VALUES($1,$2,$3,now()+interval '10 minutes')",
    )
    .bind(owner)
    .bind(&family)
    .bind(derive(family.as_bytes()))
    .execute(&pool)
    .await?;
    let token = encode(
        &Header::default(),
        &json!({"sub":email,"user_id":owner,"role_id":role,
        "session_family":family,"exp":Utc::now().timestamp()+120}),
        &EncodingKey::from_secret(signing_key.as_bytes()).expect("valid test signing key"),
    )?;
    let app = routes_with_root(Some(fixture.0.clone()))
        .merge(super::super::media_release::routes())
        .merge(super::super::console_browser::read_routes())
        .with_state(AppState {
            pool: pool.clone(),
            encryption: Some(encryption),
            secure_cookies: true,
            shutdown: CancellationToken::new(),
        });
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let origin = format!("http://{}", socket.local_addr()?);
    let server = tokio::spawn(async move { axum::serve(socket, app).await });
    crate::core::tls::install_default();
    let client = Client::builder().no_proxy().build()?;
    let prepare = |bearer: &str| {
        client
            .post(format!(
                "{origin}{BASE}?agent_id={agent_id}&uri={uri}&management=false"
            ))
            .bearer_auth(bearer)
    };
    assert_eq!(
        prepare(&api_token).send().await?.status(),
        StatusCode::UNAUTHORIZED
    );
    let response = prepare(&token).send().await?.error_for_status()?;
    let cookie = response.headers()[header::SET_COOKIE].to_str()?.to_owned();
    let body: Value = serde_json::from_slice(&response.bytes().await?)?;
    let path = body["url"].as_str().unwrap();
    assert!(cookie.contains(&format!("Path={path};")));
    assert!(
        cookie.contains("HttpOnly")
            && cookie.contains("Secure")
            && cookie.contains("SameSite=Strict")
    );
    let ticket = cookie.split(';').next().unwrap();
    let url = format!("{origin}{path}");
    assert_eq!(
        client.get(&url).send().await?.status(),
        StatusCode::UNAUTHORIZED
    );
    let range = |value: &str| {
        client
            .get(&url)
            .header(header::COOKIE, ticket)
            .header(header::RANGE, value)
    };
    let response = range("bytes=2-4").send().await?;
    assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(response.headers()[header::CONTENT_RANGE], "bytes 2-4/10");
    assert_eq!(response.headers()[header::CONTENT_TYPE], "video/mp4");
    assert_eq!(&response.bytes().await?[..], b"234");
    let response = client
        .head(&url)
        .header(header::COOKIE, ticket)
        .header(header::RANGE, "bytes=-3")
        .send()
        .await?;
    assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(response.headers()[header::CONTENT_LENGTH], "3");
    assert!(response.bytes().await?.is_empty());
    assert_eq!(
        range("bytes=2-1").send().await?.status(),
        StatusCode::RANGE_NOT_SATISFIABLE
    );
    let response = range("bytes=0-1")
        .header(header::IF_RANGE, "\"stale\"")
        .send()
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(&response.bytes().await?[..], b"0123456789");
    webdav_playback(&pool, &client, &origin, &token, agent_id).await?;
    // The ticket alone must not keep granting access to a retired file.
    let id = managed::file_id(&uri).unwrap();
    sqlx::query("UPDATE files SET deleted_at=now() WHERE id=$1")
        .bind(id)
        .execute(&pool)
        .await?;
    assert_eq!(
        range("bytes=2-4").send().await?.status(),
        StatusCode::NOT_FOUND
    );
    sqlx::query("UPDATE assignments SET deleted_at=now() WHERE user_id=$1")
        .bind(owner)
        .execute(&pool)
        .await?;
    assert_eq!(
        range("bytes=2-4").send().await?.status(),
        StatusCode::FORBIDDEN
    );
    sqlx::query("UPDATE user_refresh_sessions SET revoked_at=now() WHERE family_id=$1")
        .bind(family)
        .execute(&pool)
        .await?;
    assert_eq!(
        range("bytes=2-4").send().await?.status(),
        StatusCode::UNAUTHORIZED
    );
    server.abort();
    Ok(())
}

async fn webdav_playback(
    pool: &sqlx::PgPool,
    client: &Client,
    origin: &str,
    token: &str,
    agent_id: i32,
) -> Result<(), Box<dyn std::error::Error>> {
    const SIZE: u64 = 3 * 1024 * 1024 * 1024;
    const PATH: &str = "/remote.php/dav/files/synthetic/Sample.mp4";
    let remote = Router::new().route(
        PATH,
        axum::routing::any(|method: Method, headers: HeaderMap| async move {
            if !headers.contains_key(header::AUTHORIZATION) {
                return StatusCode::UNAUTHORIZED.into_response();
            }
            if method.as_str() == "PROPFIND" {
                return (
                    StatusCode::MULTI_STATUS,
                    format!(
                        r#"<d:multistatus xmlns:d="DAV:"><d:response><d:href>{PATH}</d:href>
            <d:propstat><d:prop><d:resourcetype/><d:getcontenttype>video/mp4</d:getcontenttype>
            <d:getcontentlength>{SIZE}</d:getcontentlength><d:getetag>"v1"</d:getetag></d:prop>
            <d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response></d:multistatus>"#
                    ),
                )
                    .into_response();
            }
            // A 3 GiB provider accepts only the exact requested suffix.
            if method != Method::GET
                || !headers
                    .get(header::RANGE)
                    .is_some_and(|v| v == "bytes=3221225470-3221225471")
            {
                return StatusCode::RANGE_NOT_SATISFIABLE.into_response();
            }
            (
                StatusCode::PARTIAL_CONTENT,
                [
                    (
                        header::CONTENT_RANGE,
                        "bytes 3221225470-3221225471/3221225472",
                    ),
                    (header::ETAG, "\"v1\""),
                ],
                "ok",
            )
                .into_response()
        }),
    );
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", socket.local_addr()?);
    let server = tokio::spawn(async move { axum::serve(socket, remote).await });
    let service = format!("player-{}", Uuid::new_v4().simple());
    let connection:i32=sqlx::query_scalar(
        "WITH service AS (
             INSERT INTO public.services(code,label,description,connection_schema,file_share_config)
             VALUES($1,'Synthetic player','',$2,$3) RETURNING id
         ) INSERT INTO public.connections(agent_id,service_id,active)
           SELECT $4,id,true FROM service RETURNING id"
    ).bind(&service)
        .bind(json!({"params":{"login":{"type":"string"},"password":{"type":"password"}}}))
        .bind(json!({"service":option_env!("WEB_DAV_PROTOCOL").expect("WebDAV fixture"),"base_url":base,"param_map":{"login":"login","password":"password"}}))
        .bind(agent_id).fetch_one(pool).await?;
    let key = Encryption::from_master_key(Some("synthetic legacy master passphrase 01"), false)?;
    sqlx::query(
        "INSERT INTO public.connection_params(connection_id,param_name,param_value)
        VALUES($1,'login','synthetic'),($1,'password',$2),($1,'services.fileindexing','recursive')",
    )
    .bind(connection)
    .bind(key.encrypt("synthetic-password"))
    .execute(pool)
    .await?;
    let selection = format!("management=true&uri={service}%3A%2F%2FSample.mp4&agent_id={agent_id}");
    let info = client
        .get(format!("{origin}/api/file-share/browser/info?{selection}"))
        .bearer_auth(token)
        .send()
        .await?
        .error_for_status()?;
    let descriptor: Value = serde_json::from_slice(&info.bytes().await?)?;
    assert_eq!(descriptor["size"], SIZE);
    let response = client
        .post(format!("{origin}{BASE}?{selection}"))
        .bearer_auth(token)
        .send()
        .await?
        .error_for_status()?;
    let ticket = response.headers()[header::SET_COOKIE]
        .to_str()?
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    let body: Value = serde_json::from_slice(&response.bytes().await?)?;
    let url = format!("{origin}{}", body["url"].as_str().unwrap());
    let range = |method: Method| {
        client
            .request(method, &url)
            .header(header::COOKIE, &ticket)
            .header(header::RANGE, "bytes=-2")
            .header(header::IF_RANGE, "\"v1\"")
    };
    let response = range(Method::HEAD).send().await?;
    assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(response.headers()[header::CONTENT_LENGTH], "2");
    let response = range(Method::GET).send().await?;
    assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(
        response.headers()[header::CONTENT_RANGE],
        "bytes 3221225470-3221225471/3221225472"
    );
    assert_eq!(response.text().await?, "ok");
    sqlx::query("UPDATE public.connections SET active=false WHERE id=$1")
        .bind(connection)
        .execute(pool)
        .await?;
    assert_eq!(
        range(Method::GET).send().await?.status(),
        StatusCode::NOT_FOUND
    );
    server.abort();
    Ok(())
}
