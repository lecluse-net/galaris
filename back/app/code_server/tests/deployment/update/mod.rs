use super::*;
use crate::app::console::fixture::Fixture;

use crate::{app::console::release_targets as targets, core::crypto::Encryption};
use uuid::Uuid;
use crate::app::code_server::maintain;
use sqlx::PgPool;
use std::{process::ExitCode, sync::Arc};
use tokio_util::sync::CancellationToken;

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_editor_update_rechecks_every_target_and_preserves_existing_credentials()
-> Result<(), Box<dyn std::error::Error>> {
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await?,
        "rust_test"
    );
    let key = Arc::new(
        Encryption::from_master_key(Some("synthetic editor master passphrase"), false).unwrap(),
    );
    let state = AppState {
        pool: pool.clone(),
        encryption: Some(key.clone()),
        secure_cookies: true,
        shutdown: CancellationToken::new(),
    };
    let create = async || -> Result<Fixture, sqlx::Error> {
        let marker = Uuid::new_v4().simple().to_string();
        let agent=sqlx::query_scalar("WITH u AS (
          INSERT INTO users(email,hashed_password,is_active) VALUES($1,'synthetic',true) RETURNING id),
          t AS (INSERT INTO titles(label,gender) VALUES('Synthetic','N') RETURNING id)
          INSERT INTO agents(code,user_id,title_id,first_name,last_name)
          SELECT $2,u.id,t.id,'Synthetic','Editor' FROM u CROSS JOIN t RETURNING id")
          .bind(format!("{marker}@example.invalid")).bind(marker).fetch_one(&pool).await?;
        Fixture::open(&pool, &key, agent).await
    };
    let first = create().await?;
    let second = create().await?;
    let ids = [first.account, second.account];
    let select = async || -> Result<Vec<Target>, sqlx::Error> {
        Ok(targets(&pool)
            .await?
            .into_iter()
            .filter(|t| ids.contains(&t.id))
            .collect())
    };
    let root = std::env::temp_dir().join(format!("synthetic-editor-{}", Uuid::new_v4()));
    assert_eq!(
        maintain(&state, select().await?, &root).await,
        ExitCode::SUCCESS
    );
    assert!(!root.exists());
    for id in ids {
        sqlx::query("INSERT INTO console_exec_credentials(id,connection_id,connection_scope,phase,encrypted_signing_key)
            VALUES(gen_random_uuid(),$1,repeat('0',64),'active',$2)")
            .bind(id).bind(key.encrypt(&"1".repeat(64))).execute(&pool).await?;
    }
    sqlx::query("UPDATE connections SET active=false WHERE id=$1")
        .bind(second.account)
        .execute(&pool)
        .await?;
    let targets = select().await?;
    assert_eq!(targets.len(), 1);
    console::check_release_authorization(&pool, &key, &targets[0], first.account, second.account).await?;
    sqlx::query("UPDATE connections SET active=true WHERE id=$1")
        .bind(second.account)
        .execute(&pool)
        .await?;
    sqlx::query("UPDATE connection_params SET param_value='ssh-executor' WHERE connection_id=$1 AND param_name='host'")
        .bind(second.account).execute(&pool).await?;
    let selected = select().await?;
    assert_eq!(selected.len(), 2);
    assert!(!configured(&selected[1], &state).await.unwrap());
    sqlx::query("UPDATE connection_params SET param_value='127.0.0.1' WHERE connection_id=$1 AND param_name='host'")
        .bind(second.account).execute(&pool).await?;
    let before = selected.iter().map(|t| t.active).collect::<Vec<_>>();
    // Both active authorizations are bound to different targets. No SSH or
    // initial installation is allowed, and the second error must be retained.
    assert_eq!(maintain(&state, selected, &root).await, ExitCode::FAILURE);
    assert_eq!(std::fs::read_dir(&root)?.count(), 2);
    assert_eq!(
        before,
        select().await?.iter().map(|t| t.active).collect::<Vec<_>>()
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM console_exec_credentials WHERE connection_id=ANY($1)"
        )
        .bind(&ids[..])
        .fetch_one(&pool)
        .await?,
        2
    );
    second.close(&pool).await?;
    first.close(&pool).await?;
    std::fs::remove_dir_all(&root)?;
    Ok(())
}

#[tokio::test]
async fn editor_install_requires_login_before_accessing_console() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/api/console", listener.local_addr().unwrap());
    let router = routes().with_state(AppState {
        pool: sqlx::postgres::PgPoolOptions::new()
            .connect_lazy_with(sqlx::postgres::PgConnectOptions::new()),
        encryption: None,
        secure_cookies: false,
        shutdown: tokio_util::sync::CancellationToken::new(),
    });
    let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    crate::core::tls::install_default();
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .build().unwrap();
    use reqwest::Method;
    let response = client
        .request(Method::POST, format!("{base}/connections/7/install-editor"))
        .send().await.unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    task.abort();
}
