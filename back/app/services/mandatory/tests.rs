use super::*;

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_mandatory_services_provision_all_eight_or_reject_without_partial_accounts()
-> Result<(), Box<dyn std::error::Error>> {
    let settings = crate::core::settings::Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = crate::core::database::pool(&settings.database);
    let mut tx = pool.begin().await?;
    let marker = uuid::Uuid::new_v4().simple().to_string();
    sqlx::query("UPDATE public.services SET code=code||'_'||$1 WHERE code=ANY($2)")
        .bind(&marker)
        .bind(CODES)
        .execute(&mut *tx)
        .await?;
    let existing = fixture_agent(&mut tx, &marker, "old", false).await?;
    let archived = fixture_agent(&mut tx, &marker, "retired", true).await?;
    synchronize(&mut tx).await?;
    let seeded = accounts(&mut tx, existing).await?;
    let expected_codes = [
        "calendar",
        "chat",
        "contact",
        "document",
        "file_sharing",
        "galaris",
        "memory",
        "work",
    ];
    assert_eq!(
        seeded
            .iter()
            .map(|(_, code, active)| (code.as_str(), *active))
            .collect::<Vec<_>>(),
        expected_codes.map(|code| (code, true))
    );
    assert!(accounts(&mut tx, archived).await?.is_empty());

    let new_agent = fixture_agent(&mut tx, &marker, "new", false).await?;
    let unrelated = fixture_agent(&mut tx, &marker, "peer", false).await?;
    let removed: Value =
        sqlx::query_scalar("SELECT connection_schema FROM public.services WHERE code='contact'")
            .fetch_one(&mut *tx)
            .await?;
    sqlx::query("UPDATE public.services SET connection_schema='{}' WHERE code='contact'")
        .execute(&mut *tx)
        .await?;
    let err = super::super::ensure_mandatory_connections(&mut tx, new_agent)
        .await
        .unwrap_err();
    assert!(
        matches!(err, DbAdminError::Plan(detail) if detail.contains("scope") && detail.contains("contact"))
    );
    assert!(accounts(&mut tx, new_agent).await?.is_empty());
    sqlx::query("UPDATE public.services SET connection_schema=$1 WHERE code='contact'")
        .bind(removed)
        .execute(&mut *tx)
        .await?;
    super::super::ensure_mandatory_connections(&mut tx, new_agent).await?;
    assert_eq!(accounts(&mut tx, new_agent).await?.len(), 8);
    assert!(accounts(&mut tx, unrelated).await?.is_empty());
    super::super::initialize_agent_connections_many(&mut tx, &[]).await?;
    assert!(matches!(
        super::super::initialize_agent_connections_many(&mut tx, &[unrelated, archived]).await,
        Err(DbAdminError::Message(_))
    ));
    assert!(accounts(&mut tx, unrelated).await?.is_empty());
    assert!(accounts(&mut tx, archived).await?.is_empty());
    let additional = fixture_agent(&mut tx, &marker, "batch", false).await?;
    ensure_connections(&mut tx, Some(&[new_agent, additional])).await?;
    let batch = accounts(&mut tx, additional).await?;
    assert_eq!(batch.len(), 8);
    ensure_connections(&mut tx, Some(&[additional, new_agent])).await?;
    assert_eq!(accounts(&mut tx, additional).await?, batch);
    assert!(accounts(&mut tx, unrelated).await?.is_empty());

    let work_service: i32 = sqlx::query_scalar(
        "UPDATE public.services SET code='task',label='Tasks' WHERE code='work' RETURNING id",
    )
    .fetch_one(&mut *tx)
    .await?;
    let work_account = seeded.iter().find(|row| row.1 == WORK).unwrap().0;
    let chat_account = seeded.iter().find(|row| row.1 == CHAT).unwrap().0;
    let chat_explicit = accounts(&mut tx, new_agent)
        .await?
        .into_iter()
        .find(|row| row.1 == CHAT)
        .unwrap()
        .0;
    sqlx::query("UPDATE public.connections SET active=false WHERE id=ANY($1)")
        .bind(&[chat_account, chat_explicit][..])
        .execute(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO public.connection_params (connection_id,param_name,param_value)
                 VALUES ($1,'chat.channel_enabled','true'), ($2,'services.management_scope','team'),
                        ($2,'services.work_delegation_scope','personal')")
        .bind(chat_explicit).bind(work_account).execute(&mut *tx).await?;
    sqlx::query("UPDATE public.services SET connection_schema=connection_schema #- '{params,services.work_delegation_scope}' WHERE id=$1")
        .bind(work_service).execute(&mut *tx).await?;
    sqlx::query(
        "INSERT INTO public.service_function_state (service_id,function_name,enabled,state)
                 VALUES ($1,'task_list',false,'disabled')",
    )
    .bind(work_service)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO public.connection_function_state (connection_id,function_name,enabled,state)
                 VALUES ($1,'task_work_update',false,'ask')",
    )
    .bind(work_account)
    .execute(&mut *tx)
    .await?;

    synchronize(&mut tx).await?;
    synchronize(&mut tx).await?;
    assert_eq!(accounts(&mut tx, existing).await?, seeded);
    assert_eq!(accounts(&mut tx, unrelated).await?.len(), 8);
    let retained_service: (i32, String) =
        sqlx::query_as("SELECT id, label FROM public.services WHERE code='work'")
            .fetch_one(&mut *tx)
            .await?;
    assert_eq!(retained_service, (work_service, "Work".into()));
    let work_schema: Value = sqlx::query_scalar(
        "SELECT connection_schema->'params' FROM public.services WHERE id=$1",
    ).bind(work_service).fetch_one(&mut *tx).await?;
    assert_eq!(work_schema[MANAGEMENT_SCOPE]["default"], "personal");
    assert!(Scope::WorkDelegation.declared_by(&work_schema[WORK_DELEGATION_SCOPE]));
    let delegation: String = sqlx::query_scalar(
        "SELECT param_value FROM public.connection_params WHERE connection_id=$1 AND param_name=$2",
    ).bind(work_account).bind(WORK_DELEGATION_SCOPE).fetch_one(&mut *tx).await?;
    assert_eq!(delegation, "personal");
    let choices: (String, String, String, String, String) = sqlx::query_as(
        "SELECT global_policy.state, local_policy.state, work_scope.param_value, chat_legacy.param_value, chat_explicit.param_value
         FROM public.service_function_state global_policy, public.connection_function_state local_policy,
              public.connection_params work_scope, public.connection_params chat_legacy, public.connection_params chat_explicit
         WHERE global_policy.service_id=$1 AND global_policy.function_name='work_list'
           AND local_policy.connection_id=$2 AND local_policy.function_name='work_progress_update'
           AND work_scope.connection_id=$2 AND work_scope.param_name='services.management_scope'
           AND chat_legacy.connection_id=$3 AND chat_legacy.param_name='chat.channel_enabled'
           AND chat_explicit.connection_id=$4 AND chat_explicit.param_name='chat.channel_enabled'",
    ).bind(work_service).bind(work_account).bind(chat_account).bind(chat_explicit).fetch_one(&mut *tx).await?;
    assert_eq!(
        choices,
        (
            "disabled".into(),
            "ask".into(),
            "team".into(),
            "false".into(),
            "true".into()
        )
    );

    sqlx::query(
        "INSERT INTO public.services (code,label,description,connection_schema,can_disable)
                 VALUES ('task','Legacy Task','','{}',false)",
    )
    .execute(&mut *tx)
    .await?;
    assert!(matches!(
        synchronize(&mut tx).await,
        Err(DbAdminError::Message(
            "Cannot migrate legacy Task Service over an ambiguous Work identity"
        ))
    ));
    assert_eq!(accounts(&mut tx, existing).await?, seeded);
    tx.rollback().await?;
    Ok(())
}

async fn fixture_agent(
    db: &mut PgConnection,
    marker: &str,
    phase: &str,
    archived: bool,
) -> Result<i32, sqlx::Error> {
    sqlx::query_scalar(
        "WITH owner AS (
            INSERT INTO public.users (email,hashed_password,is_active) VALUES ($1,'synthetic',true) RETURNING id
        ), title AS (
            INSERT INTO public.titles (label,gender) VALUES ('Fixture','N') RETURNING id
        )
        INSERT INTO public.agents (code,user_id,title_id,first_name,last_name,deleted_at)
        SELECT $2,owner.id,title.id,'Fixture','Mandatory',CASE WHEN $3 THEN now() END FROM owner,title
        RETURNING id",
    ).bind(format!("{phase}-{marker}@example.invalid")).bind(format!("{phase}-{marker}")).bind(archived)
     .fetch_one(db).await
}

async fn accounts(
    db: &mut PgConnection,
    agent_id: i32,
) -> Result<Vec<(i32, String, bool)>, sqlx::Error> {
    sqlx::query_as("SELECT c.id,s.code,c.active FROM public.connections c
                    JOIN public.services s ON s.id=c.service_id WHERE c.agent_id=$1 ORDER BY s.code")
        .bind(agent_id).fetch_all(db).await
}
