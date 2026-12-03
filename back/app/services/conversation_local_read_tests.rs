use super::*;
use galaris_database::{PgConnection, Settings};

#[test]
fn defines_the_public_read_arguments_without_authority_fields() {
    let task_get = LocalReadKind::TaskGet.input_schema();
    assert_eq!(task_get["required"], json!(["task_id"]));
    assert_eq!(task_get["properties"]["task_id"]["type"], "string");
    let task_list = LocalReadKind::TaskList.input_schema();
    assert_eq!(
        task_list["properties"]["limit"],
        json!({"type":"integer","default":10})
    );
    assert_eq!(
        task_list["properties"]["active_only"],
        json!({"type":"boolean","default":false})
    );
    let docs = LocalReadKind::DocumentationCatalog.input_schema();
    assert_eq!(docs["properties"], json!({}));
    for schema in [task_get, task_list, docs] {
        assert_eq!(schema["additionalProperties"], false);
        assert!(
            !schema["properties"]
                .as_object()
                .unwrap()
                .contains_key("connection_id")
        );
        assert!(
            !schema["properties"]
                .as_object()
                .unwrap()
                .contains_key("room_id")
        );
    }
}

async fn agent(db: &mut PgConnection, suffix: &str) -> i32 {
    let user: i32 = query_scalar(
        "INSERT INTO public.users(email,hashed_password,is_active)
         VALUES ('local-read-' || $1 || '-' || gen_random_uuid()::text || '@example.test','no-credential',true)
         RETURNING id",
    ).bind(suffix).fetch_one(&mut *db).await.unwrap();
    let title: i32 = query_scalar(
        "INSERT INTO public.titles(label,gender) VALUES ('Synthetic','X') RETURNING id",
    )
    .fetch_one(&mut *db)
    .await
    .unwrap();
    query_scalar("INSERT INTO public.agents(user_id,title_id,code,first_name,last_name)
        VALUES ($1,$2,'test-catalogue-' || substr(gen_random_uuid()::text,1,16),'Synthetic','Agent') RETURNING id")
        .bind(user).bind(title).fetch_one(db).await.unwrap()
}

async fn service(db: &mut PgConnection, code: &str, chat: bool) -> i32 {
    // Real schemas and owner registry, without fixture dependence on the
    // installation's global policy or an external provider.
    let id: i32 = query_scalar(
        r#"INSERT INTO public.services(code,label,description,can_disable,connection_schema,messenger_config)
         VALUES ($1,$1,'synthetic',false,'{"params":{}}',
                 CASE WHEN $2 THEN '{"service":"internal"}'::jsonb END)
         ON CONFLICT(code) DO UPDATE SET can_disable=false,capabilities='[]',
          messenger_config=excluded.messenger_config,task_config=NULL,mcp_config=NULL,rest_config=NULL,
          file_share_config=NULL,mail_config=NULL,calendar_config=NULL,listener_config=NULL
         RETURNING id"#,
    ).bind(code).bind(chat).fetch_one(&mut *db).await.unwrap();
    query("DELETE FROM public.service_function_state WHERE service_id=$1")
        .bind(id)
        .execute(db)
        .await
        .unwrap();
    id
}

async fn connect(db: &mut PgConnection, agent: i32, service: i32, key: Option<i32>) -> i32 {
    query_scalar(
        "INSERT INTO public.connections(agent_id,service_id,active,singleton_key)
        VALUES ($1,$2,true,$3) RETURNING id",
    )
    .bind(agent)
    .bind(service)
    .bind(key)
    .fetch_one(db)
    .await
    .unwrap()
}

async fn local(
    db: &mut PgConnection,
    connection: i32,
    name: &str,
    state: Option<&str>,
    enabled: bool,
) {
    query(
        "INSERT INTO public.connection_function_state(connection_id,function_name,enabled,state)
        VALUES ($1,$2,$3,$4) ON CONFLICT (connection_id,capability_kind,function_name)
        DO UPDATE SET state=excluded.state,enabled=excluded.enabled",
    )
    .bind(connection)
    .bind(name)
    .bind(enabled)
    .bind(state)
    .execute(db)
    .await
    .unwrap();
}

#[tokio::test]
#[ignore = "requires an isolated Atlas-converged PostgreSQL database"]
async fn real_pg_reads_keep_their_account_cascade_and_chat_scope() {
    assert_eq!(std::env::var("APP_ENV").as_deref(), Ok("test"));
    let settings = Settings::from_environment().unwrap();
    let mut db = settings
        .connect_for_write("local_chat_read_probe")
        .await
        .unwrap();
    let database: String = query_scalar("SELECT current_database()")
        .fetch_one(&mut db)
        .await
        .unwrap();
    assert!(
        database == "local_conversation_catalogue_probe"
            || database.starts_with("test_concurrency_"),
        "use an isolated qualification database"
    );
    let mut tx = db.begin().await.unwrap();
    let agent_id = agent(&mut tx, "owner").await;
    let other = agent(&mut tx, "other").await;
    let chat = service(&mut tx, "chat", true).await;
    let galaris = service(&mut tx, "galaris", false).await;
    let task = service(&mut tx, "task", false).await;
    let docs = service(&mut tx, "document", false).await;
    query("DELETE FROM public.harness_execution_configurations WHERE provider_code='internal'")
        .execute(&mut *tx)
        .await
        .unwrap();
    let messenger_connection_id = connect(&mut tx, agent_id, chat, Some(0)).await;
    let doc_account = connect(&mut tx, agent_id, galaris, Some(0)).await;
    let task_account = connect(&mut tx, agent_id, task, Some(0)).await;
    let display_account = connect(&mut tx, agent_id, docs, Some(0)).await;
    let other_task = connect(&mut tx, other, task, Some(0)).await;
    let scope = LocalReadScope {
        agent_id,
        messenger_connection_id,
        room_id: "direct:synthetic-owner".into(),
    };

    let mut writer = settings
        .connect_for_write("local_chat_read_conflict")
        .await
        .unwrap();
    let mut writing = writer.begin().await.unwrap();
    query("SELECT pg_advisory_xact_lock(147,$1)")
        .bind(task)
        .execute(&mut *writing)
        .await
        .unwrap();
    assert!(
        project_local_reads(&mut tx, &scope)
            .await
            .unwrap()
            .is_none()
    );
    writing.rollback().await.unwrap();

    let inventory = project_local_reads(&mut tx, &scope).await.unwrap().unwrap();
    assert_eq!(inventory.runtime, LocalRuntime::Ready);
    assert_eq!(
        inventory
            .reads
            .iter()
            .map(|offer| (offer.binding.kind, offer.binding.connection_id))
            .collect::<Vec<_>>(),
        vec![
            (LocalReadKind::DocumentationCatalog, doc_account),
            (LocalReadKind::TaskGet, task_account),
            (LocalReadKind::TaskList, task_account)
        ]
    );
    assert!(
        inventory
            .unmounted
            .iter()
            .any(|entry| entry.name == "task_run")
    );
    assert!(
        inventory
            .unmounted
            .iter()
            .any(|entry| entry.name == "document_show")
    );
    assert!(
        inventory
            .sole_read(LocalReadKind::DocumentationCatalog)
            .is_none()
    );
    let sealed = inventory.reads[1].binding.clone();
    assert_eq!(sealed.policy_source, Source::Software);
    assert_eq!(
        revalidate_local_read(&mut tx, &scope, &sealed)
            .await
            .unwrap(),
        Some(true)
    );
    let other_room = LocalReadScope {
        room_id: "direct:synthetic-other".into(),
        ..scope.clone()
    };
    assert_eq!(
        revalidate_local_read(&mut tx, &other_room, &sealed)
            .await
            .unwrap(),
        Some(false)
    );
    let other_scope = LocalReadScope {
        agent_id: other,
        ..scope.clone()
    };
    assert!(
        !project_local_reads(&mut tx, &other_scope)
            .await
            .unwrap()
            .unwrap()
            .reads
            .iter()
            .any(|offer| offer.binding.connection_id == other_task)
    );

    query(
        "INSERT INTO public.service_function_state(service_id,function_name,enabled,state)
        VALUES ($1,'task_get',true,'ask'),($2,'documentation_catalog',true,'ask')",
    )
    .bind(task)
    .bind(galaris)
    .execute(&mut *tx)
    .await
    .unwrap();
    assert_eq!(
        documentation_catalog_access(&mut tx, agent_id)
            .await
            .unwrap(),
        DocumentationAccess::Denied
    );
    assert_eq!(
        documentation_search_access(&mut tx, agent_id)
            .await
            .unwrap(),
        DocumentationAccess::Denied
    );
    let ask = project_local_reads(&mut tx, &scope).await.unwrap().unwrap();
    assert!(ask.unmounted.iter().any(|entry| entry.name == "task_get"
        && entry.policy_source == Source::Service
        && entry.reason == UnmountedReason::Ask));
    assert_eq!(
        revalidate_local_read(&mut tx, &scope, &sealed)
            .await
            .unwrap(),
        Some(false)
    );
    local(&mut tx, task_account, "task_get", None, true).await;
    local(
        &mut tx,
        doc_account,
        "documentation_catalog",
        Some("enabled"),
        true,
    )
    .await;
    assert_eq!(
        documentation_catalog_access(&mut tx, agent_id)
            .await
            .unwrap(),
        DocumentationAccess::Allowed
    );
    assert_eq!(
        documentation_search_access(&mut tx, agent_id)
            .await
            .unwrap(),
        DocumentationAccess::Allowed
    );
    assert_eq!(
        documentation_search_access(&mut tx, other).await.unwrap(),
        DocumentationAccess::Denied
    );
    local(
        &mut tx,
        doc_account,
        "documentation_search",
        Some("ask"),
        true,
    )
    .await;
    assert_eq!(
        documentation_search_access(&mut tx, agent_id)
            .await
            .unwrap(),
        DocumentationAccess::Denied
    );
    assert_eq!(
        documentation_catalog_access(&mut tx, agent_id)
            .await
            .unwrap(),
        DocumentationAccess::Allowed
    );
    local(
        &mut tx,
        doc_account,
        "documentation_search",
        Some("enabled"),
        true,
    )
    .await;
    let overridden = project_local_reads(&mut tx, &scope).await.unwrap().unwrap();
    let current = &overridden
        .reads
        .iter()
        .find(|offer| offer.binding.kind == LocalReadKind::TaskGet)
        .unwrap()
        .binding;
    assert_eq!(current.policy_source, Source::Connection);
    assert_eq!(
        revalidate_local_read(&mut tx, &scope, &sealed)
            .await
            .unwrap(),
        Some(false)
    );
    assert_eq!(
        revalidate_local_read(&mut tx, &scope, current)
            .await
            .unwrap(),
        Some(true)
    );

    let duplicate = connect(&mut tx, agent_id, task, None).await;
    local(&mut tx, duplicate, "task_get", Some("disabled"), false).await;
    let conflict = project_local_reads(&mut tx, &scope).await.unwrap().unwrap();
    assert!(
        !conflict
            .reads
            .iter()
            .any(|offer| offer.binding.kind == LocalReadKind::TaskGet)
    );
    assert!(
        conflict
            .unmounted
            .iter()
            .any(|entry| entry.name == "task_get"
                && entry.reason == UnmountedReason::AmbiguousAccount)
    );
    query("UPDATE public.connections SET active=false WHERE id=$1")
        .bind(duplicate)
        .execute(&mut *tx)
        .await
        .unwrap();
    assert_eq!(
        revalidate_local_read(&mut tx, &scope, current)
            .await
            .unwrap(),
        Some(true)
    );

    // Single-read qualification is possible only when the stored catalogue
    // actually disables the rest, including reads that lack a native owner.
    for (service, connection) in [
        ("chat", messenger_connection_id),
        ("task", task_account),
        ("document", display_account),
        ("galaris", doc_account),
    ] {
        for name in &builtins()[service] {
            if name != "documentation_catalog" {
                local(&mut tx, connection, name, None, false).await;
            }
        }
    }
    let single = project_local_reads(&mut tx, &scope).await.unwrap().unwrap();
    assert_eq!(
        single
            .sole_read(LocalReadKind::DocumentationCatalog)
            .unwrap()
            .binding
            .connection_id,
        doc_account
    );
    query(
        r#"INSERT INTO public.harness_execution_configurations(id,provider_code,revision,policy)
        VALUES (gen_random_uuid(),'internal',1,'{"disabled_capabilities":["execute"]}')"#,
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    let denied = project_local_reads(&mut tx, &scope).await.unwrap().unwrap();
    assert_eq!(denied.runtime, LocalRuntime::ExecuteDisabled);
    assert!(denied.reads.is_empty());
    assert_eq!(
        documentation_catalog_access(&mut tx, agent_id)
            .await
            .unwrap(),
        DocumentationAccess::Allowed
    );
    tx.rollback().await.unwrap();
}
