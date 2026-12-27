use axum::http::StatusCode;
use serde_json::{Value, json};
use sqlx::postgres::PgPoolOptions;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::{AppState, routes};

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_browser_settings_keep_approval_values_local_until_commit()
-> Result<(), Box<dyn std::error::Error>> {
    let pool = PgPoolOptions::new()
        .max_connections(2)
        .connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?)
        .await?;
    assert_eq!(sqlx::query_scalar::<_, String>("SELECT current_database()")
        .fetch_one(&pool).await?, "rust_test");
    let original = super::settings(&pool).await.unwrap();
    let mut tx = pool.begin().await?;
    let width = if original["viewport_width"] == 768 { 1024 } else { 768 };
    sqlx::query("INSERT INTO params(name,value) VALUES('BROWSER_VIEWPORT_WIDTH',$1)
                 ON CONFLICT(name) DO UPDATE SET value=excluded.value")
        .bind(width.to_string()).execute(&mut *tx).await?;
    sqlx::query("INSERT INTO params(name,value) VALUES('BROWSER_EXECUTOR_TIMEOUT_SECONDS','65.5')
                 ON CONFLICT(name) DO UPDATE SET value=excluded.value")
        .execute(&mut *tx).await?;
    let mut expected = original.clone();
    expected["viewport_width"] = json!(width);
    expected["executor_timeout_seconds"] = json!(65.5);
    assert_eq!(super::render::settings_in(&mut tx).await.unwrap(), expected);
    assert_eq!(
        super::render::take_executor_timeout(&mut expected),
        Some(std::time::Duration::from_millis(65_500))
    );
    assert!(super::render::take_executor_timeout(&mut json!({})).is_none());
    assert_eq!(super::settings(&pool).await.unwrap(), original);
    tx.rollback().await?;
    assert_eq!(super::settings(&pool).await.unwrap(), original);
    Ok(())
}

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL integration database after DbAdmin"]
async fn postgres_browser_http_checks_live_grants_and_active_connections()
-> Result<(), Box<dyn std::error::Error>> {
    // Share one rollback-only snapshot with HTTP, including pre-existing agent connections.
    let pool = PgPoolOptions::new()
        .max_connections(1)
        .connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?)
        .await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await?,
        "rust_test"
    );
    sqlx::query("BEGIN ISOLATION LEVEL REPEATABLE READ")
        .execute(&pool)
        .await?;
    let code = format!("browser-{}", Uuid::new_v4().simple());
    let token = format!("ut_{code}");
    let (role, agent): (i32, i32) = sqlx::query_as(
        "WITH person AS (
           INSERT INTO public.users(email,hashed_password,is_active)
           VALUES($1,'synthetic',true) RETURNING id
         ), test_role AS (
           INSERT INTO public.roles(code) VALUES($2) RETURNING id
         ), assigned AS (
           INSERT INTO public.assignments(user_id,role_id,is_default)
           SELECT person.id,test_role.id,true FROM person CROSS JOIN test_role
         ), credential AS (
           INSERT INTO public.user_tokens(user_id,token_encrypted,token_hash,enabled)
           SELECT id,'synthetic',encode(sha256(convert_to($3,'UTF8')),'hex'),true FROM person
         ), title AS (
           INSERT INTO public.titles(label,gender) VALUES($2,'N') RETURNING id
         ), agent AS (
           INSERT INTO public.agents(code,user_id,title_id,first_name,last_name)
           SELECT $2,person.id,title.id,'Synthetic','Browser' FROM person CROSS JOIN title RETURNING id
         )
         SELECT test_role.id,agent.id FROM test_role CROSS JOIN agent",
    )
    .bind(format!("{code}@example.invalid"))
    .bind(&code)
    .bind(&token)
    .fetch_one(&pool)
    .await?;
    sqlx::query(
        "INSERT INTO public.services(code,label,description,connection_schema)
         VALUES('browser','Browser','','{}'),($1,'Other','','{}') ON CONFLICT(code) DO NOTHING",
    )
    .bind(&code)
    .execute(&pool)
    .await?;
    sqlx::query(
        "INSERT INTO public.connections(agent_id,service_id,active)
         SELECT $1,id,true FROM public.services WHERE code=$2",
    )
    .bind(agent)
    .bind(&code)
    .execute(&pool)
    .await?;
    sqlx::query(
        "UPDATE public.connections SET active=false
         WHERE service_id IN (SELECT id FROM public.services WHERE code='browser')",
    )
    .execute(&pool)
    .await?;
    let connection: i32 = sqlx::query_scalar(
        "INSERT INTO public.connections(agent_id,service_id,active)
         SELECT $1,id,false FROM public.services WHERE code='browser' RETURNING id",
    )
    .bind(agent)
    .fetch_one(&pool)
    .await?;

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}/api/browser/status", listener.local_addr()?);
    let app = routes().with_state(AppState {
        pool: pool.clone(),
        encryption: None,
        secure_cookies: false,
        shutdown: CancellationToken::new(),
    });
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    crate::core::tls::install_default();
    let client = reqwest::Client::builder().no_proxy().build()?;
    let network_url = url.replace("/status", "/network/authorize");
    let body = json!({"owner":{"agent_id":agent},"url":"https://example.test/","method":"GET","addresses":["93.184.215.14"]});
    assert_eq!(
        client
            .post(&network_url)
            .bearer_auth(&token)
            .json(&body)
            .send()
            .await?
            .status(),
        StatusCode::UNAUTHORIZED
    );
    // A long target and all its addresses reach the usual token check.
    let mut extended = body.clone();
    extended["url"] = json!(format!("https://example.test/{}", "u".repeat(4097)));
    extended["addresses"] = json!(vec!["93.184.215.14"; 65]);
    assert_eq!(
        client
            .post(&network_url)
            .bearer_auth(&token)
            .json(&extended)
            .send()
            .await?
            .status(),
        StatusCode::UNAUTHORIZED
    );
    extended["addresses"] = json!([]);
    assert_eq!(
        client
            .post(&network_url)
            .bearer_auth(&token)
            .json(&extended)
            .send()
            .await?
            .status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let status = || client.get(&url).bearer_auth(&token).send();
    assert_eq!(
        client.get(&url).send().await?.status(),
        StatusCode::UNAUTHORIZED
    );
    for privilege in ["BROWSER_CONFIG_ACCESS", "BROWSER_CONFIG_EDIT"] {
        assert_eq!(status().await?.status(), StatusCode::FORBIDDEN);
        sqlx::query(
            "INSERT INTO public.role_privileges(role_id,privilege_id)
             SELECT $1,id FROM public.privileges WHERE code=$2",
        )
        .bind(role)
        .bind(privilege)
        .execute(&pool)
        .await?;
        for active in [false, true, false] {
            sqlx::query("UPDATE public.connections SET active=$2 WHERE id=$1")
                .bind(connection)
                .bind(active)
                .execute(&pool)
                .await?;
            assert_eq!(
                status().await?.error_for_status()?.json::<Value>().await?,
                json!({"enabled": active})
            );
        }
        sqlx::query("DELETE FROM public.role_privileges WHERE role_id=$1")
            .bind(role)
            .execute(&pool)
            .await?;
    }
    server.abort();
    sqlx::query("ROLLBACK").execute(&pool).await?;
    Ok(())
}
