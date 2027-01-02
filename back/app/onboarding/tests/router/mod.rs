use std::{sync::Arc, time::Duration};

use axum::http::StatusCode;
use chrono::Utc;
use jsonwebtoken::{EncodingKey, Header, encode};
use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::*;
use crate::{
    app::{
        llm::setup_status::has_configured_chat_model,
        process::setup_status::has_configured_processes, skill::has_configured_skills,
    },
    core::{
        crypto::Encryption, params,
        settings::Settings,
    },
};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

async fn disposable_pool() -> TestResult<PgPool> {
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = crate::core::database::pool(&settings.database);
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await?,
        "rust_test"
    );
    Ok(pool)
}

struct Principal {
    email: String,
    id: i32,
    role: i32,
}

impl Principal {
    fn token(&self, key: &str) -> TestResult<String> {
        Ok(encode(
            &Header::default(),
            &json!({
                "sub": self.email, "user_id": self.id, "role_id": self.role,
                "exp": Utc::now().timestamp() + 120,
            }),
            &EncodingKey::from_secret(key.as_bytes()).expect("valid test signing key"),
        )?)
    }
}

async fn principal(
    db: &mut PgConnection,
    marker: &str,
    privileges: &[&str],
) -> TestResult<Principal> {
    let email = format!("onboarding-{marker}@example.invalid");
    let (id, role): (i32, i32) = sqlx::query_as(
        "WITH person AS (
           INSERT INTO public.users (email, hashed_password, is_active)
           VALUES ($1,'synthetic',true) RETURNING id
         ), test_role AS (
           INSERT INTO public.roles(code) VALUES($2) RETURNING id
         ), membership AS (
           INSERT INTO public.assignments (user_id,role_id,is_default)
           SELECT person.id,test_role.id,true FROM person CROSS JOIN test_role
         ), granted AS (
           INSERT INTO public.role_privileges (role_id,privilege_id)
           SELECT test_role.id,p.id FROM test_role JOIN public.privileges p ON p.code=ANY($3)
         )
         SELECT person.id,test_role.id FROM person CROSS JOIN test_role",
    )
    .bind(&email)
    .bind(format!("onboarding-{marker}"))
    .bind(privileges)
    .fetch_one(db)
    .await?;
    Ok(Principal { email, id, role })
}

async fn agent(db: &mut PgConnection, owner: i32, code: &str) -> TestResult<i32> {
    Ok(sqlx::query_scalar(
        "WITH title AS (
           INSERT INTO public.titles(label,gender) VALUES($1,'N') RETURNING id
         )
         INSERT INTO public.agents(code,user_id,title_id,first_name,last_name)
         SELECT $1,$2,id,'Synthetic','Setup' FROM title RETURNING id",
    )
    .bind(code)
    .bind(owner)
    .fetch_one(db)
    .await?)
}

async fn service(db: &mut PgConnection, code: &str) -> TestResult<i32> {
    Ok(sqlx::query_scalar(
        "INSERT INTO public.services(code,label,description,connection_schema,messenger_config)
         VALUES($1,'Synthetic setup',repeat('description ',5000),'{}','{\"service\":\"telegram\"}')
         RETURNING id",
    )
    .bind(code)
    .fetch_one(db)
    .await?)
}

async fn process(
    db: &mut PgConnection,
    marker: &str,
    service: i32,
    agent: Option<i32>,
) -> TestResult<i32> {
    Ok(sqlx::query_scalar(
        "WITH sharing AS (
           INSERT INTO public.share_configs(id,resource_kind)
           VALUES($1,'process') RETURNING id
         )
         INSERT INTO public.process_definitions(agent_id,service_id,engine_process_id,label,share_id,share_kind)
         SELECT $2::integer,$3::integer,$4::text,'Synthetic',id,'process'
         FROM sharing RETURNING id",
    )
    .bind(Uuid::new_v4())
    .bind(agent)
    .bind(service)
    .bind(marker)
    .fetch_one(db)
    .await?)
}

fn status(privileged: bool, configured: bool) -> Value {
    json!({"show": privileged && !configured, "has_privilege": privileged, "has_data": configured})
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_onboarding_overview_http_uses_current_privileges_and_management_scope()
-> TestResult {
    let pool = disposable_pool().await?;
    let marker = Uuid::new_v4().simple().to_string();
    let mut fixture = pool.begin().await?;
    let owner = principal(
        &mut fixture,
        &format!("owner-{marker}"),
        &[
            "CONNECTION_EDIT",
            "AGENT_EDIT",
            "PROCESS_LAUNCH",
            "SKILL_ASSIGN",
            "LLM_PROVIDER_EDIT",
        ],
    )
    .await?;
    let manager = principal(
        &mut fixture,
        &format!("manager-{marker}"),
        &["AGENT_MANAGE_ALL", "AGENT_EDIT"],
    )
    .await?;
    let reader = principal(&mut fixture, &format!("reader-{marker}"), &[]).await?;
    let actor_agent = agent(&mut fixture, owner.id, &format!("setup-{marker}")).await?;
    let owner_service = service(&mut fixture, &format!("setup-service-{marker}")).await?;
    let conn: i32 = sqlx::query_scalar(
        "INSERT INTO public.connections(agent_id,service_id,active) VALUES($1,$2,false) RETURNING id",
    )
    .bind(actor_agent)
    .bind(owner_service)
    .fetch_one(&mut *fixture)
    .await?;
    let definition = process(&mut fixture, &marker, owner_service, Some(actor_agent)).await?;
    let language_original = load_param(&mut fixture, "DEFAULT_LANGUAGE").await?;
    let channels_original = load_param(&mut fixture, "MESSENGER_ENABLED_CHANNELS").await?;
    store_param(&mut fixture, "DEFAULT_LANGUAGE", Some("")).await?;
    store_param(&mut fixture, "MESSENGER_ENABLED_CHANNELS", Some("[]")).await?;
    fixture.commit().await?;

    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".to_string());
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let signing_key = params::auth_key(&pool, &encryption).await?;
    let owner_token = owner.token(&signing_key)?;
    let manager_token = manager.token(&signing_key)?;
    let reader_token = reader.token(&signing_key)?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}/api/onboarding/overview", listener.local_addr()?);
    let shutdown = CancellationToken::new();
    let state = AppState {
        pool: pool.clone(),
        encryption: Some(encryption),
        secure_cookies: false,
        shutdown: shutdown.clone(),
    };
    let stop = shutdown.clone();
    let server = tokio::spawn(async move {
        axum::serve(listener, crate::app::onboarding::routes().with_state(state))
            .with_graceful_shutdown(stop.cancelled_owned())
            .await
    });
    crate::core::tls::install_default();
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()?;
    assert_eq!(
        client.get(&url).send().await?.status(),
        StatusCode::UNAUTHORIZED
    );
    let get = async |token: &str| -> TestResult<Value> {
        Ok(client
            .get(&url)
            .bearer_auth(token)
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?)
    };
    let body = get(&owner_token).await?;
    let public = get(&reader_token).await?;
    let global = get(&manager_token).await?;
    assert_eq!(body["language_configured"], false);
    assert_eq!(body["agents"], status(true, true));
    assert_eq!(body["connections"], status(true, false));
    assert_eq!(body["processes"], status(true, true));
    assert_eq!(body["tools"], status(false, true));
    assert_eq!(body["llm_provider"]["has_privilege"], true);
    assert_eq!(body["skills"]["has_privilege"], true);
    assert_eq!(body["skills_access"], true);
    assert_eq!(body["processes_access"], true);
    assert_eq!(public["agents"], status(false, false));
    assert_eq!(public["connections"], status(false, false));
    assert_eq!(public["tools"], status(false, true));
    assert_eq!(public["skills_access"], false);
    assert_eq!(public["processes_access"], false);
    assert_eq!(global["agents"], status(true, true));
    assert_eq!(get(&reader_token).await?, public);

    let mut fixture = pool.begin().await?;
    store_param(&mut fixture, "DEFAULT_LANGUAGE", Some("fr")).await?;
    store_param(
        &mut fixture,
        "MESSENGER_ENABLED_CHANNELS",
        Some("[\"telegram\"]"),
    )
    .await?;
    fixture.commit().await?;
    assert_eq!(get(&owner_token).await?["connections"], status(true, false));
    sqlx::query("UPDATE public.connections SET active = true WHERE id=$1")
        .bind(conn)
        .execute(&pool)
        .await?;
    let ready = get(&owner_token).await?;
    assert_eq!(ready["language_configured"], true);
    assert_eq!(ready["connections"], status(true, true));
    assert_eq!(
        get(&reader_token).await?["connections"],
        status(false, false)
    );
    assert_eq!(
        get(&manager_token).await?["connections"],
        status(false, true)
    );

    // A scoped manager loses the archived Agent without deleting its setup rows.
    sqlx::query("UPDATE public.agents SET deleted_at=now() WHERE id=$1")
        .bind(actor_agent)
        .execute(&pool)
        .await?;
    let archived = get(&owner_token).await?;
    assert_eq!(archived["agents"], status(true, false));
    assert_eq!(archived["connections"], status(true, false));
    assert_eq!(archived["processes"], status(true, false));
    let global_archived = get(&manager_token).await?;
    assert_eq!(global_archived["connections"], status(false, true));
    assert_eq!(global_archived["processes"], status(false, true));

    let mut fixture = pool.begin().await?;
    sqlx::query("UPDATE public.assignments SET deleted_at=now() WHERE user_id=$1")
        .bind(manager.id)
        .execute(&mut *fixture)
        .await?;
    fixture.commit().await?;
    let revoked = get(&manager_token).await?;
    assert_eq!(revoked["agents"], status(false, false));
    assert_eq!(revoked["connections"], status(false, false));

    shutdown.cancel();
    server.await??;
    let mut fixture = pool.begin().await?;
    restore_param(&mut fixture, "DEFAULT_LANGUAGE", language_original).await?;
    restore_param(
        &mut fixture,
        "MESSENGER_ENABLED_CHANNELS",
        channels_original,
    )
    .await?;
    let share: Uuid =
        sqlx::query_scalar("DELETE FROM public.process_definitions WHERE id=$1 RETURNING share_id")
            .bind(definition)
            .fetch_one(&mut *fixture)
            .await?;
    sqlx::query("DELETE FROM public.share_configs WHERE id=$1")
        .bind(share)
        .execute(&mut *fixture)
        .await?;
    sqlx::query("DELETE FROM public.connections WHERE id=$1")
        .bind(conn)
        .execute(&mut *fixture)
        .await?;
    sqlx::query("DELETE FROM public.services WHERE id=$1")
        .bind(owner_service)
        .execute(&mut *fixture)
        .await?;
    let title: i32 = sqlx::query_scalar("DELETE FROM public.agents WHERE id=$1 RETURNING title_id")
        .bind(actor_agent)
        .fetch_one(&mut *fixture)
        .await?;
    sqlx::query("DELETE FROM public.titles WHERE id=$1")
        .bind(title)
        .execute(&mut *fixture)
        .await?;
    for who in [owner, manager, reader] {
        sqlx::query("DELETE FROM public.assignments WHERE user_id=$1")
            .bind(who.id)
            .execute(&mut *fixture)
            .await?;
        sqlx::query("DELETE FROM public.role_privileges WHERE role_id=$1")
            .bind(who.role)
            .execute(&mut *fixture)
            .await?;
        sqlx::query("DELETE FROM public.roles WHERE id=$1")
            .bind(who.role)
            .execute(&mut *fixture)
            .await?;
        sqlx::query("DELETE FROM public.users WHERE id=$1")
            .bind(who.id)
            .execute(&mut *fixture)
            .await?;
    }
    fixture.commit().await?;
    Ok(())
}

async fn load_param(db: &mut PgConnection, name: &str) -> TestResult<Option<Option<String>>> {
    Ok(
        sqlx::query_scalar("SELECT value FROM public.params WHERE name=$1")
            .bind(name)
            .fetch_optional(db)
            .await?,
    )
}

async fn store_param(db: &mut PgConnection, name: &str, value: Option<&str>) -> TestResult {
    sqlx::query(
        "INSERT INTO public.params(name,value) VALUES($1,$2)
                  ON CONFLICT(name) DO UPDATE SET value=excluded.value",
    )
    .bind(name)
    .bind(value)
    .execute(db)
    .await?;
    Ok(())
}

async fn restore_param(
    db: &mut PgConnection,
    name: &str,
    value: Option<Option<String>>,
) -> TestResult {
    match value {
        Some(value) => store_param(db, name, value.as_deref()).await?,
        None => {
            sqlx::query("DELETE FROM public.params WHERE name=$1")
                .bind(name)
                .execute(db)
                .await?;
        }
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_onboarding_overview_configured_credentials_and_public_catalogues() -> TestResult {
    let pool = disposable_pool().await?;
    let mut tx = pool.begin().await?;
    let marker = Uuid::new_v4().simple().to_string();
    sqlx::query("UPDATE public.llm_providers SET is_active=false")
        .execute(&mut *tx)
        .await?;
    sqlx::query("UPDATE public.skills SET deleted_at=now() WHERE deleted_at IS NULL")
        .execute(&mut *tx)
        .await?;
    sqlx::query("UPDATE public.process_definitions SET deleted_at=now() WHERE deleted_at IS NULL")
        .execute(&mut *tx)
        .await?;

    assert!(!has_configured_chat_model(&mut tx).await?);
    // Both catalogue identity and legacy endpoint matching retain their auth rules.
    for (index, (catalog_code, endpoint, credential, initially_ready)) in [
        (None, "https://OPENROUTER.ai/api/v1/", "api_key", false),
        (
            Some("openai-chatgpt"),
            "https://synthetic.example.invalid/v1",
            "oauth_credentials",
            false,
        ),
        (None, "http://synthetic.example.invalid:11434", "", true),
    ]
    .into_iter()
    .enumerate()
    {
        if let Some(code) = catalog_code {
            // Fixture rows can coexist with catalogue rows through history.
            sqlx::query("UPDATE public.llm_providers SET deleted_at=now() WHERE catalog_code=$1 AND deleted_at IS NULL")
                .bind(code).execute(&mut *tx).await?;
        }
        let provider: i32 = sqlx::query_scalar(
            "INSERT INTO public.llm_providers(name,catalog_code,base_url)
             VALUES($1,$2,$3) RETURNING id",
        )
        .bind(format!("setup-{index}-{marker}"))
        .bind(catalog_code)
        .bind(endpoint)
        .fetch_one(&mut *tx)
        .await?;
        let model: i32 = sqlx::query_scalar(
            "INSERT INTO public.llms(llm_provider_id,code,llm_name,label,service_capabilities)
             VALUES($1,$2,'test/model','Synthetic','[\"embedding\"]') RETURNING id",
        )
        .bind(provider)
        .bind(format!("setup-model-{index}-{marker}"))
        .fetch_one(&mut *tx)
        .await?;
        assert!(!has_configured_chat_model(&mut tx).await?);
        sqlx::query("UPDATE public.llms SET service_capabilities='[\"chat\"]' WHERE id=$1")
            .bind(model)
            .execute(&mut *tx)
            .await?;
        assert_eq!(has_configured_chat_model(&mut tx).await?, initially_ready);
        if !credential.is_empty() {
            let statement = format!("UPDATE public.llm_providers SET {credential}=$2 WHERE id=$1");
            sqlx::query(sqlx::AssertSqlSafe(statement.as_str()))
                .bind(provider)
                .bind("synthetic-value")
                .execute(&mut *tx)
                .await?;
            assert!(has_configured_chat_model(&mut tx).await?);
            sqlx::query(sqlx::AssertSqlSafe(statement.as_str()))
                .bind(provider)
                .bind("")
                .execute(&mut *tx)
                .await?;
            assert!(!has_configured_chat_model(&mut tx).await?);
        }
        sqlx::query("UPDATE public.llms SET deleted_at=now() WHERE id=$1")
            .bind(model)
            .execute(&mut *tx)
            .await?;
        assert!(!has_configured_chat_model(&mut tx).await?);
    }

    let owner = principal(&mut tx, &format!("catalogue-{marker}"), &[]).await?;
    let owner_agent = agent(&mut tx, owner.id, &format!("catalogue-{marker}")).await?;
    sqlx::query("INSERT INTO public.skills(code,label,owner_agent_id) VALUES($1,'Synthetic',$2)")
        .bind(format!("private-{marker}"))
        .bind(owner_agent)
        .execute(&mut *tx)
        .await?;
    assert!(!has_configured_skills(&mut tx).await?);
    sqlx::query("INSERT INTO public.skills(code,label) VALUES($1,'Synthetic')")
        .bind(format!("shared-{marker}"))
        .execute(&mut *tx)
        .await?;
    assert!(has_configured_skills(&mut tx).await?);

    let service = service(&mut tx, &format!("catalogue-{marker}")).await?;
    assert!(!has_configured_processes(&mut tx, None).await?);
    let scoped = process(
        &mut tx,
        &format!("scoped-{marker}"),
        service,
        Some(owner_agent),
    )
    .await?;
    assert!(has_configured_processes(&mut tx, Some(owner.id)).await?);
    assert!(!has_configured_processes(&mut tx, Some(i32::MAX)).await?);
    sqlx::query("UPDATE public.process_definitions SET deleted_at=now() WHERE id=$1")
        .bind(scoped)
        .execute(&mut *tx)
        .await?;
    assert!(!has_configured_processes(&mut tx, None).await?);
    process(&mut tx, &format!("common-{marker}"), service, None).await?;
    assert!(has_configured_processes(&mut tx, Some(i32::MAX)).await?);
    tx.rollback().await?;
    Ok(())
}
