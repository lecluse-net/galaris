use super::*;
use serde_json::Value;

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_team_list_policy_is_locked_and_ask_does_not_authorize()
-> Result<(), Box<dyn std::error::Error>> {
    let settings = crate::core::settings::Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = crate::core::database::pool(&settings.database);
    sqlx::query(
        "INSERT INTO public.services (code, label, description, connection_schema)
         VALUES ('agent', 'Agent', '', '{}') ON CONFLICT (code) DO NOTHING",
    )
    .execute(&pool)
    .await?;
    let service: i32 =
        sqlx::query_scalar("SELECT id FROM public.services WHERE code = 'agent'")
            .fetch_one(&pool)
            .await?;
    let mut fixture = pool.begin().await?;
    let id = uuid::Uuid::new_v4().simple().to_string();
    let agent: i32 = sqlx::query_scalar(
        "WITH owner AS (
            INSERT INTO public.users (email, hashed_password, is_active)
            VALUES ($1, 'synthetic', true) RETURNING id
         ), title AS (
            INSERT INTO public.titles (label, gender) VALUES ('Fixture', 'N') RETURNING id
         )
         INSERT INTO public.agents (code, user_id, title_id, first_name, last_name)
         SELECT $2, owner.id, title.id, 'Fixture', 'Policy' FROM owner CROSS JOIN title
         RETURNING id",
    )
    .bind(format!("policy-{id}@example.invalid"))
    .bind(format!("policy-{id}"))
    .fetch_one(&mut *fixture)
    .await?;
    let connection: i32 = sqlx::query_scalar(
        "INSERT INTO public.connections (service_id, agent_id, active) VALUES ($1, $2, true) RETURNING id",
    ).bind(service).bind(agent).fetch_one(&mut *fixture).await?;
    sqlx::query(
        "INSERT INTO public.connection_function_state (connection_id, function_name, enabled, state)
         VALUES ($1, 'team_list', true, 'ask')",
    ).bind(connection).execute(&mut *fixture).await?;

    let lock_for_write = || {
        sqlx::query("SELECT id FROM public.services WHERE id = $1 FOR NO KEY UPDATE NOWAIT")
            .bind(service)
    };
    let mut observer = pool.begin().await?;
    lock_for_write().execute(&mut *observer).await?;
    observer.rollback().await?;

    assert_eq!(
        lock_policy(&mut fixture, agent).await?,
        (
            PolicyScope {
                service_id: service,
                connection_id: connection
            },
            PolicyMode::Ask,
            PolicySource::Connection,
        )
    );
    assert_eq!(
        authorize(&mut fixture, agent).await,
        Err(InferenceError::Forbidden)
    );
    let mut observer = pool.begin().await?;
    let blocked = lock_for_write().execute(&mut *observer).await.unwrap_err();
    assert_eq!(
        blocked
            .as_database_error()
            .and_then(|error| error.code())
            .as_deref(),
        Some("55P03")
    );
    observer.rollback().await?;

    use crate::app::connection::capabilities::{Level, write};
    let declaration = native_capabilities::TEAM_LIST.capability();
    let scope = PolicyScope {
        service_id: service,
        connection_id: connection,
    };
    let name = format!("{}-{id}", "é".repeat(701));
    let description = "文".repeat(1_001);
    sqlx::query("INSERT INTO public.agent_groups(name, description) VALUES($1,$2)")
        .bind(&name)
        .bind(format!("{description} token=synthetic-secret end"))
        .execute(&mut *fixture)
        .await?;
    for (global, local, expected_mode, expected_source) in [
        (
            State::Default,
            State::Default,
            PolicyMode::Enabled,
            PolicySource::Software,
        ),
        (
            State::Ask,
            State::Default,
            PolicyMode::Ask,
            PolicySource::Tool,
        ),
        (
            State::Disabled,
            State::Ask,
            PolicyMode::Ask,
            PolicySource::Connection,
        ),
        (
            State::Ask,
            State::Enabled,
            PolicyMode::Enabled,
            PolicySource::Connection,
        ),
        (
            State::Enabled,
            State::Disabled,
            PolicyMode::Disabled,
            PolicySource::Connection,
        ),
    ] {
        write(
            &mut fixture,
            connection,
            service,
            declaration,
            Level::Service {
                inherit_connection: false,
            },
            global,
        )
        .await
        .expect("store global team policy");
        write(
            &mut fixture,
            connection,
            service,
            declaration,
            Level::Connection,
            local,
        )
        .await
        .expect("store local team policy");
        assert_eq!(
            lock_policy(&mut fixture, agent).await?,
            (scope, expected_mode, expected_source)
        );
        if expected_mode == PolicyMode::Enabled {
            let binding = authorize(&mut fixture, agent).await?;
            let arguments = TeamList { search: id.clone(), ..Default::default() };
            let response = binding.list(&mut fixture, arguments).await?;
            let page: Value = serde_json::from_str(&response)?;
            assert_eq!(page["items"][0]["name"], name);
            assert_eq!(page["items"][0]["description"], format!("{description} token=[redacted] end"));
            assert!(!response.contains("synthetic-secret"));
        } else {
            assert_eq!(authorize(&mut fixture, agent).await, Err(InferenceError::Forbidden));
        }
    }
    fixture.rollback().await?;
    Ok(())
}

#[test]
fn team_list_pages_preserve_the_requested_count_and_all_unicode_text() {
    let rows = (1..=20)
        .map(|id| TeamRow {
            id,
            name: format!("Équipe {id}\r\nbleue"),
            description: "é".repeat(301),
            human_count: 2,
            agent_count: 3,
        })
        .collect();
    let response = page(rows, 5, 15).unwrap();
    assert!(response.chars().count() > 4000);
    let value: Value = serde_json::from_str(&response).unwrap();
    assert_eq!(value["count"], 15);
    assert_eq!(value["has_more"], true);
    assert_eq!(value["next_offset"], value["count"].as_i64().unwrap() + 5);
    assert_eq!(value["items"][0]["name"], "Équipe 1 bleue");
    assert!(value["items"][0]["agent_id"].is_null());
    assert_eq!(value["items"][0]["human_count"], 2);
    assert_eq!(
        value["items"][0]["description"].as_str().unwrap(),
        "é".repeat(301)
    );
}
