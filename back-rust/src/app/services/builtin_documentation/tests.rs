use super::super::{ensure_mandatory_connections, mandatory::synchronize};
use super::*;
use serde_json::{Value, json};

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_builtin_documentation_services_seed_and_preserve_explicit_policies()
-> Result<(), Box<dyn std::error::Error>> {
    let settings = crate::core::settings::Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = crate::core::database::pool(&settings.database);
    let mut tx = pool.begin().await?;
    let marker = uuid::Uuid::new_v4().simple().to_string();
    // Simulate absent definitions without deleting rows used by the shared test database.
    sqlx::query("UPDATE public.services SET code=code||'_'||$1 WHERE code IN ($2,$3)")
        .bind(&marker)
        .bind(GALARIS)
        .bind(FILE_SHARING)
        .execute(&mut *tx)
        .await?;
    let agent = fixture_agent(&mut tx, &marker, false).await?;
    let archived = fixture_agent(&mut tx, &marker, true).await?;

    synchronize(&mut tx).await?;
    let catalogue = definition(&mut tx, GALARIS).await?;
    let files = definition(&mut tx, FILE_SHARING).await?;
    for (definition, label) in [(&catalogue, "Galaris"), (&files, "File sharing")] {
        assert_eq!(definition["label"], label);
        assert!(!definition["description"].as_str().unwrap().is_empty());
        assert_eq!(definition["can_disable"], false);
        assert_eq!(definition["connection_schema"], json!({"params": {}}));
        assert_eq!(definition["global_params"], json!({}));
        assert_eq!(definition["capabilities"], json!([]));
    }
    let (catalogue_id, files_id) = (
        catalogue["id"].as_i64().unwrap() as i32,
        files["id"].as_i64().unwrap() as i32,
    );
    let provisioned = accounts(&mut tx, agent).await?;
    assert_eq!(provisioned.len(), 2);
    assert!(
        provisioned
            .iter()
            .all(|account| account.2 && account.3 == Some(0))
    );
    assert_eq!(
        provisioned
            .iter()
            .map(|account| account.1)
            .collect::<Vec<_>>(),
        [files_id, catalogue_id]
    );
    assert!(accounts(&mut tx, archived).await?.is_empty());

    let new_agent = fixture_agent(&mut tx, &format!("n{marker}"), false).await?;
    let other_agent = fixture_agent(&mut tx, &format!("o{marker}"), false).await?;
    ensure_mandatory_connections(&mut tx, new_agent).await?;
    assert_eq!(accounts(&mut tx, new_agent).await?.len(), 2);
    assert!(accounts(&mut tx, other_agent).await?.is_empty());

    // Simulate an existing installation with settings, old metadata and explicit decisions.
    let file_account = provisioned[0].0;
    let schema = json!({"params": {"synthetic": {"type": "string"}}});
    let globals = json!({"synthetic": "preserve-global"});
    let capabilities = json!(["synthetic.compatibility"]);
    sqlx::query(
        "UPDATE public.services SET label='Old label',description='Old description',can_disable=true,
            connection_schema=$2,global_params=$3,capabilities=$4 WHERE id=$1",
    )
    .bind(files_id).bind(&schema).bind(&globals).bind(&capabilities).execute(&mut *tx).await?;
    sqlx::query("UPDATE public.connections SET active=false WHERE id=$1")
        .bind(file_account)
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "INSERT INTO public.connection_params (connection_id,param_name,param_value)
         VALUES ($1,'synthetic','preserve-local')",
    )
    .bind(file_account)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO public.service_function_state (service_id,function_name,enabled,state)
         VALUES ($1,'documentation_catalog',false,'disabled')",
    )
    .bind(catalogue_id)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO public.connection_function_state (connection_id,function_name,enabled,state)
         VALUES ($1,'file_read',false,'ask')",
    )
    .bind(file_account)
    .execute(&mut *tx)
    .await?;
    synchronize(&mut tx).await?;

    assert_eq!(accounts(&mut tx, agent).await?, provisioned);
    assert_eq!(definition(&mut tx, GALARIS).await?, catalogue);
    let mut expected = files;
    expected["connection_schema"] = schema;
    expected["global_params"] = globals;
    expected["capabilities"] = capabilities;
    assert_eq!(definition(&mut tx, FILE_SHARING).await?, expected);
    let access: (String, bool, String, bool, String) = sqlx::query_as(
        "SELECT sf.state,sf.enabled,cf.state,cf.enabled,cp.param_value
         FROM public.service_function_state sf, public.connection_function_state cf, public.connection_params cp
         WHERE sf.service_id=$1 AND sf.function_name='documentation_catalog' AND sf.capability_kind='tool'
           AND cf.connection_id=$2 AND cf.function_name='file_read' AND cf.capability_kind='tool'
           AND cp.connection_id=$2 AND cp.param_name='synthetic'",
    )
    .bind(catalogue_id).bind(file_account).fetch_one(&mut *tx).await?;
    assert_eq!(
        access,
        (
            "disabled".into(),
            false,
            "ask".into(),
            false,
            "preserve-local".into()
        )
    );

    let versions = row_versions(&mut tx, agent).await?;
    synchronize(&mut tx).await?;
    assert_eq!(row_versions(&mut tx, agent).await?, versions);
    tx.rollback().await?;
    Ok(())
}

async fn fixture_agent(
    db: &mut PgConnection,
    marker: &str,
    archived: bool,
) -> Result<i32, sqlx::Error> {
    let kind = if archived { "archived" } else { "live" };
    sqlx::query_scalar(
        "WITH owner AS (
            INSERT INTO public.users (email,hashed_password,is_active) VALUES ($1,'synthetic',true) RETURNING id
        ), title AS (
            INSERT INTO public.titles (label,gender) VALUES ('Fixture','N') RETURNING id
        )
        INSERT INTO public.agents (code,user_id,title_id,first_name,last_name,deleted_at)
        SELECT $2,owner.id,title.id,'Fixture','Documentation',CASE WHEN $3 THEN now() END FROM owner,title
        RETURNING id",
    )
    .bind(format!("{kind}-{marker}@example.invalid"))
    .bind(format!("{kind}-{marker}"))
    .bind(archived)
    .fetch_one(db)
    .await
}

async fn definition(db: &mut PgConnection, code: &str) -> Result<Value, sqlx::Error> {
    sqlx::query_scalar("SELECT to_jsonb(s) FROM public.services s WHERE s.code=$1")
        .bind(code)
        .fetch_one(db)
        .await
}

async fn accounts(
    db: &mut PgConnection,
    agent: i32,
) -> Result<Vec<(i32, i32, bool, Option<i32>)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT c.id,c.service_id,c.active,c.singleton_key FROM public.connections c
         JOIN public.services s ON s.id=c.service_id WHERE c.agent_id=$1 AND s.code IN ($2,$3) ORDER BY s.code",
    )
    .bind(agent).bind(GALARIS).bind(FILE_SHARING).fetch_all(db).await
}

async fn row_versions(
    db: &mut PgConnection,
    agent: i32,
) -> Result<Vec<(String, String)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT s.ctid::text,c.ctid::text FROM public.services s JOIN public.connections c ON s.id=c.service_id
         WHERE c.agent_id=$1 AND s.code IN ($2,$3) ORDER BY s.code",
    )
    .bind(agent).bind(GALARIS).bind(FILE_SHARING).fetch_all(db).await
}
