use std::sync::Arc;

use reqwest::RequestBuilder;
use serde_json::json;
use sha2::{Digest, Sha256};
use sqlx::postgres::PgPoolOptions;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

use super::*;
use crate::core::crypto::Encryption;
use futures_util::future::BoxFuture;
use sqlx::PgPool;

const ADMIN: &str = "observer-admin@example.invalid";
const MANAGED: &str = "observer-managed@example.invalid";
const INVITED: &str = "observer-invited@example.invalid";
const REJECTED: &str = "observer-rejected@example.invalid";
const PASSWORD: &str = "Fixture!Observer42";
const INVITATION: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";

fn project(db: &mut PgConnection, id: i32, active: bool) -> BoxFuture<'_, Result<(), sqlx::Error>> {
    Box::pin(async move {
        // The rejected signup writes successfully, but its projection's deferred FK rejects COMMIT.
        sqlx::query(
            "INSERT INTO user_lifecycle_test_projection(user_id, recipient, active)
             SELECT id, CASE WHEN email=$2 THEN -1 ELSE id END, $3 FROM users WHERE id=$1
             ON CONFLICT (user_id) DO UPDATE SET active=EXCLUDED.active",
        )
        .bind(id)
        .bind(REJECTED)
        .bind(active)
        .execute(db)
        .await?;
        Ok(())
    })
}

fn observe(
    pool: PgPool,
    user_id: Option<i32>,
) -> BoxFuture<'static, Result<(), Box<dyn std::error::Error + Send + Sync>>> {
    Box::pin(async move {
        sqlx::query(
            "INSERT INTO user_lifecycle_test_observations(user_id, snapshot)
             SELECT event.id, jsonb_build_array(
                 u.is_active, u.language, u.invitation_pending,
                 u.invitation_digest IS NULL AND u.invitation_expires_at IS NULL,
                 p.active, EXISTS(SELECT 1 FROM assignments a JOIN roles r ON r.id=a.role_id
                                 WHERE a.user_id=u.id AND r.code='admin' AND a.deleted_at IS NULL))
             FROM (VALUES ($1::integer)) event(id)
             LEFT JOIN users u ON u.id=event.id
             LEFT JOIN user_lifecycle_test_projection p ON p.user_id=u.id",
        )
        .bind(user_id)
        .execute(&pool)
        .await?;
        Err("synthetic observer failure after reading committed account".into())
    })
}

async fn request(request: RequestBuilder, expected: StatusCode) -> Value {
    let response = request.send().await.unwrap();
    let status = response.status();
    let body = response.text().await.unwrap();
    assert_eq!(status, expected, "{body}");
    if body.is_empty() {
        Value::Null
    } else {
        serde_json::from_str(&body).unwrap()
    }
}

#[tokio::test]
#[ignore = "requires its own freshly synchronized rust_account_observer database"]
async fn account_lifecycle_observer_sees_only_committed_changes() {
    let pool = PgPoolOptions::new()
        .max_connections(4)
        .connect(&std::env::var("GALARIS_ACCOUNT_OBSERVER_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_account_observer"
    );
    assert!(
        sqlx::query_scalar::<_, bool>("SELECT NOT EXISTS(SELECT 1 FROM users)")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "This test exercises first signup and requires its own empty disposable database"
    );

    sqlx::raw_sql(
        "CREATE TABLE user_lifecycle_test_projection (
            user_id integer PRIMARY KEY, recipient integer NOT NULL REFERENCES users(id) DEFERRABLE INITIALLY DEFERRED,
            active boolean NOT NULL
         );
         CREATE TABLE user_lifecycle_test_observations (
            seq bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
            user_id integer NOT NULL, snapshot jsonb NOT NULL
         );",
    )
    .execute(&pool)
    .await
    .unwrap();

    let master = std::env::var("ENCRYPTION_MASTER_KEY").unwrap();
    let app = crate::core::authorize::identity_routes()
        .merge(crate::core::authorize::account_routes(AccountHooks {
            project_access: project,
            notify_initial_teams: |_| Box::pin(async { panic!("no initial team requested") }),
            settings: &[],
        }))
        .layer(Extension(UserAccessObserver(observe)))
        .with_state(AppState {
            pool: pool.clone(),
            encryption: Some(Arc::new(
                Encryption::from_master_key(Some(&master), false).unwrap(),
            )),
            secure_cookies: false,
            shutdown: CancellationToken::new(),
        });
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/api/auth", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
        .unwrap();
    });
    crate::core::tls::install_default();
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(std::time::Duration::from_secs(8))
        .build()
        .unwrap();
    let registration = format!("{base}/register");
    request(
        client
            .post(&registration)
            .json(&json!({"email":REJECTED,"password":PASSWORD})),
        StatusCode::INTERNAL_SERVER_ERROR,
    )
    .await;
    assert!(
        !sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM users WHERE email=$1)")
            .bind(REJECTED)
            .fetch_one(&pool)
            .await
            .unwrap()
    );
    let credentials = json!({"email":ADMIN,"password":PASSWORD,"language":"en"});
    let administrator = request(
        client.post(&registration).json(&credentials),
        StatusCode::CREATED,
    )
    .await;
    let admin_id = administrator["id"].as_i64().unwrap() as i32;
    let account_version = || {
        sqlx::query_scalar::<_, String>("SELECT xmin::text FROM public.users WHERE id=$1")
            .bind(admin_id)
            .fetch_one(&pool)
    };
    let fresh = account_version().await.unwrap();
    let session = request(
        client.post(format!("{base}/login-json")).json(&credentials),
        StatusCode::OK,
    )
    .await;
    let browser = session["access_token"].as_str().unwrap();
    assert_eq!(fresh, account_version().await.unwrap(), "a clean login need not rewrite the account");

    let created = request(
        client
            .post(format!("{base}/users"))
            .bearer_auth(browser)
            .json(&json!({"email":MANAGED,"password":PASSWORD,"is_active":false})),
        StatusCode::CREATED,
    )
    .await;
    let managed_id = created["id"].as_i64().unwrap() as i32;
    request(
        client.post(format!("{base}/login-json"))
            .json(&json!({"email":MANAGED,"password":PASSWORD})),
        StatusCode::UNAUTHORIZED,
    ).await;
    let update = || {
        client
            .put(format!("{base}/users/{managed_id}"))
            .bearer_auth(browser)
    };
    request(update().json(&json!({"is_active":true})), StatusCode::OK).await;
    request(
        update().json(&json!({"display_name":"Synthetic contact"})),
        StatusCode::OK,
    )
    .await;
    let change_language = || {
        client
            .put(format!("{base}/me"))
            .bearer_auth(browser)
            .json(&json!({"language":"fr"}))
    };
    request(change_language(), StatusCode::OK).await;
    // Explicit no-op language commits can retry an earlier failed observer.
    let changed = account_version().await.unwrap();
    assert_ne!(fresh, changed);
    request(change_language(), StatusCode::OK).await;
    assert_eq!(changed, account_version().await.unwrap());

    let invited_id: i32 = sqlx::query_scalar(
        "INSERT INTO users(email, hashed_password, is_active, invitation_pending, invitation_digest, invitation_expires_at, language)
         VALUES($1,'synthetic pending account',false,true,$2,now()+interval '1 hour','zh') RETURNING id",
    )
    .bind(INVITED)
    .bind(hex::encode(Sha256::digest(INVITATION.as_bytes())))
    .fetch_one(&pool)
    .await
    .unwrap();
    let acceptance = || {
        client
            .post(format!("{base}/invitations/accept"))
            .json(&json!({"token":INVITATION,"password":PASSWORD,"password_confirmation":PASSWORD}))
    };
    request(acceptance(), StatusCode::NO_CONTENT).await;
    request(acceptance(), StatusCode::BAD_REQUEST).await;

    let observed: Vec<(i32, Value)> = sqlx::query_as(
        "SELECT user_id,snapshot FROM user_lifecycle_test_observations ORDER BY seq",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        observed,
        [
            (admin_id, json!([true, "en", false, true, true, true])),
            (managed_id, json!([false, null, false, true, null, false])),
            (managed_id, json!([true, null, false, true, true, false])),
            (admin_id, json!([true, "fr", false, true, true, true])),
            (admin_id, json!([true, "fr", false, true, true, true])),
            (invited_id, json!([true, "zh", false, true, true, false])),
        ]
    );
    check_profile_preferences(&client, &base, browser, managed_id).await;
    check_rejected_passwords(&client, &base, browser, managed_id).await;
    let help = format!("{base}/me/help-dismissals");
    request(
        client.put(format!("{help}/documents")).bearer_auth(browser),
        StatusCode::NO_CONTENT,
    ).await;
    for (email, expected) in [(MANAGED, json!([])), (ADMIN, json!(["documents"]))] {
        let fresh = request(
            client.post(format!("{base}/login-json"))
                .json(&json!({"email":email,"password":PASSWORD})),
            StatusCode::OK,
        ).await;
        let read = client.get(&help).bearer_auth(fresh["access_token"].as_str().unwrap());
        assert_eq!(request(read, StatusCode::OK).await, expected);
    }
    server.abort();
    sqlx::raw_sql("DROP TABLE user_lifecycle_test_projection, user_lifecycle_test_observations")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM users WHERE id=ANY($1)")
        .bind(vec![admin_id, managed_id, invited_id])
        .execute(&pool)
        .await
        .unwrap();
}

async fn check_rejected_passwords(
    client: &reqwest::Client,
    base: &str,
    browser: &str,
    managed_id: i32,
) {
    for (password, kind) in [
        ("Short!42".to_owned(), "string_too_short"),
        ("Password12345".to_owned(), "value_error"),
        ("Synthetic!42".repeat(7), "string_too_long"),
    ] {
        for route in ["me".to_owned(), format!("users/{managed_id}")] {
            let body = request(
                client.put(format!("{base}/{route}"))
                    .bearer_auth(browser)
                    .json(&json!({"password":password})),
                StatusCode::UNPROCESSABLE_ENTITY,
            ).await;
            let error = &body["detail"][0];
            assert_eq!(error["loc"], json!(["body","password"]));
            assert_eq!(error["type"], kind);
            assert!(error.get("input").is_none());
            assert!(!body.to_string().contains(&password));
        }
    }
}

async fn check_profile_preferences(
    client: &reqwest::Client,
    base: &str,
    browser: &str,
    managed_id: i32,
) {
    let profile = format!("{base}/me");
    let read = |url: &str| request(client.get(url).bearer_auth(browser), StatusCode::OK);
    let save = |changes: Value, status| {
        request(client.put(&profile).bearer_auth(browser).json(&changes), status)
    };
    let other = format!("{base}/users/{managed_id}");
    let untouched = read(&other).await;
    let mut expected = read(&profile).await;
    assert_eq!(expected["document_open_mode"], "split");
    assert_eq!(expected["document_library_mode"], "folders");
    for (field, value) in [
        ("language", "zh"),
        ("document_open_mode", "dialog"),
        ("document_library_mode", "topics"),
        ("document_library_mode", "agents"),
        ("document_open_mode", "split"),
        ("document_library_mode", "folders"),
    ] {
        expected[field] = json!(value);
        assert_eq!(save(json!({(field): value}), StatusCode::OK).await, expected);
        assert_eq!(read(&profile).await, expected);
        assert_eq!(read(&other).await, untouched);
    }
    for changes in [
        json!({"language":"unknown"}),
        json!({"language":"en","document_open_mode":"window"}),
        json!({"document_open_mode":"dialog","document_library_mode":"unknown"}),
    ] {
        save(changes, StatusCode::UNPROCESSABLE_ENTITY).await;
        assert_eq!(read(&profile).await, expected);
    }
}
