use super::*;
use crate::app::console::fixture::Fixture;

#[test]
fn editor_update_diagnostics_keep_failure_identity_without_remote_output() {
    let root = std::env::temp_dir().join(format!("synthetic-editor-{}", Uuid::new_v4()));
    let mut progress = Progress::new();
    progress.stage("deploy");
    let error = native::release_error(
        &["editor", "preflight", "edit"],
        5,
        b"Creating the editor user namespace: synthetic-private-credential",
    );
    progress.remote(&error);
    diagnostics::report(&root, Some(12), &progress, Some(502));
    let file = std::fs::read_dir(&root)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let result = std::fs::read_to_string(file).unwrap();
    assert!(!result.contains("synthetic-private-credential"));
    let payload: Value = serde_json::from_str(&result).unwrap();
    assert_eq!(payload["details"]["exit_code"], 5);
    assert_eq!(payload["details"]["command"], "editor preflight edit");
    assert_eq!(payload["causes"][0]["message"], "native_namespaces");
    std::fs::remove_dir_all(&root).unwrap();
}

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
    assert_eq!(select().await?.len(), 1);
    sqlx::query("UPDATE connections SET active=true WHERE id=$1")
        .bind(second.account)
        .execute(&pool)
        .await?;
    sqlx::query("UPDATE connection_params SET param_value='ssh-executor' WHERE connection_id=$1 AND param_name='host'")
        .bind(second.account).execute(&pool).await?;
    let selected = select().await?;
    assert_eq!(selected.len(), 2);
    assert!(!selected[1].configured(&state).await.unwrap());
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
