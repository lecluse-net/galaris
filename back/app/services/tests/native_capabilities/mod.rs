use super::*;

#[test]
fn work_run_is_enabled_and_advertised_on_work_only() {
    let work_run = for_configuration("work", false)
        .find(|tool| tool.name == "work_run")
        .expect("Work policy declaration");
    assert_eq!(work_run.capability().default, State::Enabled);
    assert!(work_run.conversation);
    assert!(for_service("work", false).any(|tool| tool.name == work_run.name));
    assert!(!for_configuration("chat", false).any(|tool| tool.name == work_run.name));
}

#[test]
fn console_commands_are_work_only_and_default_to_approval_except_reads() {
    let mut names = Vec::new();
    for tool in for_service("console", false) {
        let expected = match tool.name {
            "console_status" | "console_poll" => State::Enabled,
            "console_exec" | "console_start" | "console_write" | "console_stop" => State::Ask,
            name => panic!("Unexpected Console tool {name}"),
        };
        assert_eq!(tool.capability().default, expected);
        assert!(!tool.conversation);
        assert!(for_configuration("console", false).any(|configured| configured.name == tool.name));
        assert!(!names.contains(&tool.name));
        names.push(tool.name);
    }
    assert_eq!(names.len(), 6);
}

#[test]
fn native_directory_and_documentation_are_declared_on_their_exact_services() {
    let codes = ["agent", "galaris", "file_sharing", "synthetic"];
    for (name, owner) in [
        (TEAM_LIST.name, "agent"),
        (TEAM_MEMBERS.name, "agent"),
        (AGENT_LIST.name, "agent"),
        (AGENT_GET.name, "agent"),
        (AGENT_TEAM_LIST.name, "agent"),
        (AGENT_HARNESS_GET.name, "agent"),
        (AGENT_HARNESS_SET.name, "agent"),
        (AGENT_HARNESS_RESET.name, "agent"),
        (AGENT_HARNESS_BLOCKERS.name, "agent"),
        (AGENT_GROUP_LIST.name, "agent"),
        (AGENT_TITLE_LIST.name, "agent"),
        (DocumentationTool::Catalogue.name(), "galaris"),
        (DocumentationTool::Search.name(), "galaris"),
        (FILE_READ.name, "file_sharing"),
    ] {
        let declared_for: Vec<_> = codes
            .into_iter()
            .filter(|code| for_service(code, false).any(|tool| tool.name == name))
            .collect();
        assert_eq!(declared_for, [owner]);
    }
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_documentation_capabilities_recheck_the_same_active_account_and_both_permissions()
-> Result<(), Box<dyn std::error::Error>> {
    let settings = crate::core::settings::Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = crate::core::database::pool(&settings.database);
    let mut tx = pool.begin().await?;
    let agent = fixture_agent(&mut tx).await?;
    let service = fixture_service(&mut tx, "galaris").await?;
    assert_eq!(
        documentation_access(&mut tx, agent, DocumentationTool::Catalogue).await,
        Err(InferenceError::Forbidden)
    );
    let connection = fixture_account(&mut tx, service, agent).await?;
    for tool in [DocumentationTool::Catalogue, DocumentationTool::Search] {
        capabilities::write(
            &mut tx,
            connection,
            service,
            tool.declaration().capability(),
            capabilities::Level::Service {
                inherit_connection: true,
            },
            State::Default,
        )
        .await
        .expect("reset synthetic service policies in the test transaction");
    }
    documentation_access(&mut tx, agent, DocumentationTool::Search).await?;
    capabilities::write(
        &mut tx,
        connection,
        service,
        DocumentationTool::Search.declaration().capability(),
        capabilities::Level::Connection,
        State::Ask,
    )
    .await
    .expect("remember a local Ask");
    documentation_access(&mut tx, agent, DocumentationTool::Catalogue).await?;
    assert_eq!(
        documentation_access(&mut tx, agent, DocumentationTool::Search).await,
        Err(InferenceError::Forbidden)
    );
    capabilities::write(
        &mut tx,
        connection,
        service,
        DocumentationTool::Search.declaration().capability(),
        capabilities::Level::Connection,
        State::Enabled,
    )
    .await
    .expect("enable search locally");
    capabilities::write(
        &mut tx,
        connection,
        service,
        DocumentationTool::Catalogue.declaration().capability(),
        capabilities::Level::Service {
            inherit_connection: false,
        },
        State::Disabled,
    )
    .await
    .expect("disable the catalogue globally");
    assert_eq!(
        documentation_access(&mut tx, agent, DocumentationTool::Search).await,
        Err(InferenceError::Forbidden)
    );
    capabilities::write(
        &mut tx,
        connection,
        service,
        DocumentationTool::Catalogue.declaration().capability(),
        capabilities::Level::Connection,
        State::Enabled,
    )
    .await
    .expect("restore the local override");
    documentation_access(&mut tx, agent, DocumentationTool::Search).await?;
    sqlx::query("UPDATE public.connections SET active=false WHERE id=$1")
        .bind(connection)
        .execute(&mut *tx)
        .await?;
    assert_eq!(
        documentation_access(&mut tx, agent, DocumentationTool::Catalogue).await,
        Err(InferenceError::Forbidden)
    );
    tx.rollback().await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_documentation_file_read_requires_both_live_permissions_but_not_search()
-> Result<(), Box<dyn std::error::Error>> {
    let settings = crate::core::settings::Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = crate::core::database::pool(&settings.database);
    let mut tx = pool.begin().await?;
    let agent = fixture_agent(&mut tx).await?;
    let galaris = fixture_service(&mut tx, "galaris").await?;
    let file_sharing = fixture_service(&mut tx, "file_sharing").await?;
    let catalogue = fixture_account(&mut tx, galaris, agent).await?;
    let catalogue_tool = DocumentationTool::Catalogue.declaration();
    set_local(&mut tx, galaris, catalogue, catalogue_tool, State::Enabled).await;
    set_local(
        &mut tx,
        galaris,
        catalogue,
        DocumentationTool::Search.declaration(),
        State::Disabled,
    )
    .await;
    assert_eq!(
        documentation_file_read_access(&mut tx, agent).await,
        Err(InferenceError::Forbidden)
    );

    let file = fixture_account(&mut tx, file_sharing, agent).await?;
    set_local(&mut tx, file_sharing, file, &FILE_READ, State::Enabled).await;
    documentation_file_read_access(&mut tx, agent).await?;
    assert_eq!(
        documentation_access(&mut tx, agent, DocumentationTool::Search).await,
        Err(InferenceError::Forbidden)
    );

    for (service, connection, tool) in [
        (galaris, catalogue, catalogue_tool),
        (file_sharing, file, &FILE_READ),
    ] {
        for state in [State::Ask, State::Disabled] {
            set_local(&mut tx, service, connection, tool, state).await;
            assert_eq!(
                documentation_file_read_access(&mut tx, agent).await,
                Err(InferenceError::Forbidden)
            );
        }
        set_local(&mut tx, service, connection, tool, State::Enabled).await;
        documentation_file_read_access(&mut tx, agent).await?;
        for active in [false, true] {
            sqlx::query("UPDATE public.connections SET active=$2 WHERE id=$1")
                .bind(connection)
                .bind(active)
                .execute(&mut *tx)
                .await?;
            if active {
                documentation_file_read_access(&mut tx, agent).await?;
            } else {
                assert_eq!(
                    documentation_file_read_access(&mut tx, agent).await,
                    Err(InferenceError::Forbidden)
                );
            }
        }
    }
    tx.rollback().await?;
    Ok(())
}

async fn fixture_agent(tx: &mut Transaction<'_, Postgres>) -> Result<i32, sqlx::Error> {
    let marker = uuid::Uuid::new_v4().simple().to_string();
    sqlx::query_scalar(
        "WITH owner AS (
            INSERT INTO public.users (email,hashed_password,is_active)
            VALUES ($1,'synthetic',true) RETURNING id
        ), title AS (
            INSERT INTO public.titles (label,gender) VALUES ('Fixture','N') RETURNING id
        )
        INSERT INTO public.agents (code,user_id,title_id,first_name,last_name)
        SELECT $2,owner.id,title.id,'Fixture','Documentation' FROM owner,title RETURNING id",
    )
    .bind(format!("docs-{marker}@example.invalid"))
    .bind(format!("docs-{marker}"))
    .fetch_one(&mut **tx)
    .await
}

async fn fixture_service(
    tx: &mut Transaction<'_, Postgres>,
    code: &str,
) -> Result<i32, sqlx::Error> {
    sqlx::query_scalar(
        "INSERT INTO public.services (code,label,description,connection_schema)
         VALUES ($1,'Fixture documentation source','','{}') ON CONFLICT (code) DO UPDATE SET code=EXCLUDED.code
         RETURNING id",
    )
    .bind(code)
    .fetch_one(&mut **tx)
    .await
}

async fn fixture_account(
    tx: &mut Transaction<'_, Postgres>,
    service: i32,
    agent: i32,
) -> Result<i32, sqlx::Error> {
    sqlx::query_scalar(
        "INSERT INTO public.connections (service_id,agent_id,active) VALUES ($1,$2,true) RETURNING id",
    )
    .bind(service)
    .bind(agent)
    .fetch_one(&mut **tx)
    .await
}

async fn set_local(
    tx: &mut Transaction<'_, Postgres>,
    service: i32,
    connection: i32,
    tool: &Tool,
    state: State,
) {
    capabilities::write(
        tx,
        connection,
        service,
        tool.capability(),
        capabilities::Level::Connection,
        state,
    )
    .await
    .expect("set the exact account policy");
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_agent_tool_and_skill_catalogues_follow_configuration()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::app::tools::{Destination, Tools};
    use crate::core::store;
    use std::sync::Arc;
    let settings = crate::core::settings::Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = crate::core::database::pool(&settings.database);
    let crate::core::websocket::Wakeup::Observer(_, connected) = crate::core::websocket::store_wakeup()
        else { unreachable!() };
    connected(&pool, true);
    let mut tx = pool.begin().await?;
    let agent = fixture_agent(&mut tx).await?;
    let other = fixture_agent(&mut tx).await?;
    let media = fixture_service(&mut tx, "multimedia").await?;
    let connection = fixture_account(&mut tx, media, agent).await?;
    let console = fixture_service(&mut tx, "console").await?;
    fixture_account(&mut tx, console, agent).await?;
    set_local(&mut tx, media, connection, &IMAGE_READ, State::Enabled).await;
    tx.commit().await?;
    let mut tx = pool.begin().await?;
    let chat = Tools { sources: &crate::modules::TOOL_SOURCES, pool: &pool, agent, destination: Destination::Chat };
    let work = Tools { destination: Destination::Work, ..chat };
    let peer = Tools { agent: other, ..chat };
    let first = chat.get_tools(&mut tx).await?;
    assert!(Arc::ptr_eq(&first, &chat.get_tools(&mut tx).await?));
    let jobs = work.get_tools(&mut tx).await?;
    assert!(!Arc::ptr_eq(&first, &jobs));
    assert!(jobs.iter().any(|d| d.tool.name == "console_status"));
    assert!(!first.iter().any(|d| d.tool.name == "console_status"));
    for list in [&first, &jobs] {
        assert!(list.iter().any(|d| d.tool.name == "image_read"));
        assert!(!list.iter().any(|d| d.tool.name.starts_with("vnc_")));
    }
    assert!(!peer.get_tools(&mut tx).await?.iter().any(|d| d.account.1 == connection));
    set_local(&mut tx, media, connection, &IMAGE_READ, State::Disabled).await;
    store::commit(tx, &pool, &["connections"]).await?;
    let mut tx = pool.begin().await?;
    for service in [chat, work] {
        assert!(!service.get_tools(&mut tx).await?.iter().any(|d| d.tool.name == "image_read"));
    }
    let skill: i32 = sqlx::query_scalar(
        "SELECT id FROM skills WHERE code='galaris' AND owner_agent_id IS NULL",
    ).fetch_one(&mut *tx).await?;
    sqlx::query("INSERT INTO agent_skills(agent_id,skill_id,active) VALUES ($1,$2,true)
        ON CONFLICT (agent_id,skill_id) DO UPDATE SET active=true")
        .bind(agent).bind(skill).execute(&mut *tx).await?;
    store::commit(tx, &pool, &["skills"]).await?;
    let mut tx = pool.begin().await?;
    let guides = chat.get_skills(&mut tx).await?;
    assert!(guides.iter().any(|g| g.source.package_id == skill));
    assert!(Arc::ptr_eq(&guides, &chat.get_skills(&mut tx).await?));
    assert!(!Arc::ptr_eq(&guides, &work.get_skills(&mut tx).await?));
    assert!(!Arc::ptr_eq(&guides, &peer.get_skills(&mut tx).await?));
    store::invalidate(&pool, &["skills"]);
    assert!(!Arc::ptr_eq(&guides, &chat.get_skills(&mut tx).await?));
    sqlx::query("UPDATE agent_skills SET active=false WHERE agent_id=$1 AND skill_id=$2")
        .bind(agent).bind(skill).execute(&mut *tx).await?;
    store::commit(tx, &pool, &["skills"]).await?;
    let mut tx = pool.begin().await?;
    for service in [chat, work] {
        assert!(!service.get_skills(&mut tx).await?.iter().any(|g| g.source.package_id == skill));
    }
    connected(&pool, false);
    tx.rollback().await?;
    Ok(())
}

#[test]
fn delegated_tool_contracts_keep_their_schemas_and_approval_policy() {
    use crate::app::services::{service_change, service_reads};

    for op in ServiceChange::ALL {
        if matches!(op, ServiceChange::Topic(_) | ServiceChange::Skill(_) | ServiceChange::Goal(_)
            | ServiceChange::TestAccount) || op.account().is_some()
        {
            let tool = op.tool();
            assert_eq!(tool.capability().default, State::Ask, "{}", tool.name);
            assert!(!tool.conversation, "{}", tool.name);
            let schema = service_change::schema(op);
            assert!(schema.is_object(), "{}", tool.name);
            jsonschema::validator_for(&schema).expect("valid delegated change schema");
        }
    }
    for op in [ServiceRead::AccountFunctions, ServiceRead::Connection] {
        let schema = service_reads::schema(op);
        assert!(schema.is_object(), "{}", op.tool().name);
        jsonschema::validator_for(&schema).expect("valid connection read schema");
    }
}
