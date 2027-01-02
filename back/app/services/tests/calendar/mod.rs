use serde_json::json;
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use crate::app::services::providers::calendar::connection::{CalendarConnectionError, ManagementScope, options, resolve};
use crate::{
    app::{connection::capabilities, services::mandatory},
    core::crypto::Encryption,
};

async fn agent(db: &mut PgConnection, deleted: bool) -> i32 {
    let code = format!("calendar-{}", Uuid::new_v4());
    sqlx::query_scalar(
        "WITH owner AS (
           INSERT INTO public.users (email,hashed_password,is_active) VALUES ($1,'synthetic',true) RETURNING id
         ), title AS (
           INSERT INTO public.titles (label,gender) VALUES ($2,'N') RETURNING id
         )
         INSERT INTO public.agents (code,user_id,title_id,first_name,last_name,deleted_at)
         SELECT $2,owner.id,title.id,'Calendar','Fixture',CASE WHEN $3 THEN now() END FROM owner,title
         RETURNING id",
    )
    .bind(format!("{code}@example.invalid"))
    .bind(code)
    .bind(deleted)
    .fetch_one(db)
    .await
    .unwrap()
}

async fn pool() -> PgPool {
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test"
    );
    pool
}

async fn param(db: &mut PgConnection, id: i32, name: &str, value: &str) {
    sqlx::query("INSERT INTO public.connection_params (connection_id,param_name,param_value) VALUES ($1,$2,$3)
        ON CONFLICT (connection_id,param_name) DO UPDATE SET param_value=EXCLUDED.param_value")
        .bind(id).bind(name).bind(value).execute(db).await.unwrap();
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_services_calendar_provisions_and_preserves_legacy_account_identities() {
    let pool = pool().await;
    let mut tx = pool.begin().await.unwrap();
    let owner = agent(&mut tx, false).await;
    let other = agent(&mut tx, false).await;
    let deleted = agent(&mut tx, true).await;
    mandatory::synchronize(&mut tx).await.unwrap();
    let system = resolve(&mut tx, owner, None, None, true).await.unwrap().id;
    let previous: i32 = sqlx::query_scalar(
        "UPDATE public.services SET code='agenda' WHERE code='calendar' RETURNING id",
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let provider: i32 = sqlx::query_scalar(
        "INSERT INTO public.services (code,label,description,connection_schema,calendar_config)
         VALUES ('calendar','Synthetic old provider','','{}','{}') RETURNING id",
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    sqlx::query("INSERT INTO public.services (code,label,description,connection_schema) VALUES ('calendar-provider','Occupied','','{}')")
        .execute(&mut *tx).await.unwrap();
    let account: i32 = sqlx::query_scalar("INSERT INTO public.connections(service_id,agent_id,active) VALUES ($1,$2,false) RETURNING id")
        .bind(provider).bind(owner).fetch_one(&mut *tx).await.unwrap();
    param(
        &mut tx,
        account,
        "password",
        "synthetic-existing-ciphertext",
    )
    .await;
    param(&mut tx, system, "services.management_scope", "team").await;
    sqlx::query("UPDATE public.connections SET active=false WHERE id=$1")
        .bind(system)
        .execute(&mut *tx)
        .await
        .unwrap();
    mandatory::synchronize(&mut tx).await.unwrap();
    mandatory::synchronize(&mut tx).await.unwrap();

    let current = resolve(&mut tx, owner, None, None, false).await.unwrap();
    assert_eq!(current.id, system);
    assert_eq!(
        current.management_scope(&mut tx).await.unwrap(),
        Some(ManagementScope::Team)
    );
    let old_account: (i32, String, bool, String) = sqlx::query_as(
        "SELECT s.id,s.code,c.active,p.param_value FROM public.connections c JOIN public.services s ON s.id=c.service_id
         JOIN public.connection_params p ON p.connection_id=c.id AND p.param_name='password' WHERE c.id=$1",
    ).bind(account).fetch_one(&mut *tx).await.unwrap();
    assert_eq!(
        old_account,
        (
            provider,
            "calendar-provider-2".into(),
            false,
            "synthetic-existing-ciphertext".into()
        )
    );
    let service_id: i32 =
        sqlx::query_scalar("SELECT id FROM public.services WHERE code='calendar'")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    assert_eq!(service_id, previous);
    assert!(matches!(
        resolve(&mut tx, other, Some(system), None, false).await,
        Err(CalendarConnectionError::Unavailable)
    ));
    assert!(options(&mut tx, Some(&[])).await.unwrap().is_empty());
    assert!(options(&mut tx, Some(&[deleted])).await.unwrap().is_empty());
    let owned = options(&mut tx, Some(&[owner])).await.unwrap();
    assert_eq!(
        owned.iter().map(|option| option.id).collect::<Vec<_>>(),
        [system, account]
    );
    let global = options(&mut tx, None).await.unwrap();
    assert!(global.iter().all(|option| option.agent_id.is_some()));
    assert!(global.iter().any(|option| option.agent_id == Some(other)));
    assert!(!global.iter().any(|option| option.agent_id == Some(deleted)));
    tx.rollback().await.unwrap();
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_services_calendar_binds_accounts_and_resolves_live_parameters() {
    let pool = pool().await;
    let mut tx = pool.begin().await.unwrap();
    let owner = agent(&mut tx, false).await;
    let other = agent(&mut tx, false).await;
    mandatory::synchronize(&mut tx).await.unwrap();
    let native = resolve(&mut tx, owner, None, None, true).await.unwrap();
    sqlx::query("UPDATE public.services SET global_params=$1 WHERE code='calendar'")
        .bind(json!({"services.management_scope": {"value": "all", "forced": true}}))
        .execute(&mut *tx)
        .await
        .unwrap();
    assert_eq!(
        native.management_scope(&mut tx).await.unwrap(),
        Some(ManagementScope::Personal)
    );
    param(
        &mut tx,
        native.id,
        "services.management_scope",
        "unexpected-scope",
    )
    .await;
    assert_eq!(native.management_scope(&mut tx).await.unwrap(), None);

    let encryption =
        Encryption::from_master_key(Some("synthetic legacy master passphrase 01"), false).unwrap();
    let wrong_key =
        Encryption::from_master_key(Some("synthetic unrelated master passphrase 02"), false)
            .unwrap();
    let code = format!("calendar-provider-{}", Uuid::new_v4());
    let stored_config = json!({"settings":{"source_kind":"caldav"},"param_map":{"url":"url","username":"login","password":"password"}});
    let service: i32 = sqlx::query_scalar(
        "INSERT INTO public.services(code,label,description,calendar_config,connection_schema,global_params)
         VALUES ($1,'Synthetic provider','',$2,$3,$4) RETURNING id",
    ).bind(&code).bind(&stored_config)
        .bind(json!({"params":{"url":{"type":"password"},"password":{"type":"password"},"login":{"type":"string"}}}))
        .bind(json!({
            "url":{"value":encryption.encrypt("https://calendar.example.invalid/dav/"),"forced":true},
            "login":{"value":"synthetic-global-login","forced":false},
            "password":{"value":"synthetic-old-plaintext","forced":false}
        }))
        .fetch_one(&mut *tx).await.unwrap();
    let ids: Vec<i32> = sqlx::query_scalar(
        "INSERT INTO public.connections(service_id,agent_id,active,singleton_key)
        VALUES ($1,$2,true,0),($1,$2,true,NULL),($1,$3,true,0) RETURNING id",
    )
    .bind(service)
    .bind(owner)
    .bind(other)
    .fetch_all(&mut *tx)
    .await
    .unwrap();
    param(&mut tx, ids[0], "url", "https://different.example.invalid/").await;
    param(&mut tx, ids[0], "login", "synthetic-local-login").await;
    param(&mut tx, ids[0], "password", "").await;

    assert_eq!(
        resolve(&mut tx, owner, None, None, false).await.unwrap().id,
        native.id
    );
    assert!(matches!(
        resolve(&mut tx, owner, None, Some(&code), false).await,
        Err(CalendarConnectionError::Ambiguous)
    ));
    assert!(matches!(
        resolve(&mut tx, owner, Some(ids[2]), Some(&code), false).await,
        Err(CalendarConnectionError::Unavailable)
    ));
    assert!(matches!(
        resolve(&mut tx, owner, Some(ids[0]), Some("Calendar"), false).await,
        Err(CalendarConnectionError::Unavailable)
    ));
    let bound = resolve(&mut tx, owner, Some(ids[0]), Some(&code), false)
        .await
        .unwrap();
    assert_eq!(bound.setting("source_kind"), Some("caldav"));
    assert_eq!(
        bound
            .parameter(&mut tx, "url", Some(&encryption))
            .await
            .unwrap()
            .as_deref(),
        Some("https://calendar.example.invalid/dav/")
    );
    assert_eq!(
        bound
            .parameter(&mut tx, "username", Some(&encryption))
            .await
            .unwrap()
            .as_deref(),
        Some("synthetic-local-login")
    );
    assert_eq!(
        bound
            .parameter(&mut tx, "password", Some(&encryption))
            .await
            .unwrap()
            .as_deref(),
        Some("synthetic-old-plaintext")
    );
    assert!(matches!(
        bound.parameter(&mut tx, "url", Some(&wrong_key)).await,
        Err(CalendarConnectionError::InvalidSecret)
    ));

    sqlx::query("UPDATE public.services SET calendar_config=jsonb_set(calendar_config,'{param_map,url}','\"password\"') WHERE id=$1")
        .bind(service).execute(&mut *tx).await.unwrap();
    assert!(matches!(
        bound.parameter(&mut tx, "url", Some(&encryption)).await,
        Err(CalendarConnectionError::Unavailable)
    ));
    sqlx::query("UPDATE public.services SET calendar_config=$1 WHERE id=$2")
        .bind(stored_config)
        .bind(service)
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("UPDATE public.connections SET active=false WHERE id=$1")
        .bind(ids[0])
        .execute(&mut *tx)
        .await
        .unwrap();
    assert!(matches!(
        bound.parameter(&mut tx, "url", Some(&encryption)).await,
        Err(CalendarConnectionError::Unavailable)
    ));
    tx.rollback().await.unwrap();
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_services_calendar_global_capability_changes_inherit_only_on_the_selected_account()
{
    use capabilities::{Capability, Kind, Level, State, write};

    let pool = pool().await;
    let mut tx = pool.begin().await.unwrap();
    let owner = agent(&mut tx, false).await;
    let other = agent(&mut tx, false).await;
    mandatory::synchronize(&mut tx).await.unwrap();
    let system = resolve(&mut tx, owner, None, None, true).await.unwrap().id;
    let sibling = resolve(&mut tx, other, None, None, true).await.unwrap().id;
    let service: i32 = sqlx::query_scalar("SELECT id FROM public.services WHERE code='calendar'")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    let tool = Capability {
        name: "calendar_create_event",
        kind: Kind::Tool,
        default: State::Enabled,
        native: true,
    };
    let prompt = Capability {
        kind: Kind::Prompt,
        native: false,
        ..tool
    };
    write(
        &mut tx,
        system,
        service,
        tool,
        Level::Connection,
        State::Disabled,
    )
    .await
    .unwrap();
    write(
        &mut tx,
        sibling,
        service,
        tool,
        Level::Connection,
        State::Enabled,
    )
    .await
    .unwrap();
    write(
        &mut tx,
        system,
        service,
        prompt,
        Level::Connection,
        State::Ask,
    )
    .await
    .unwrap();

    let inherited = write(
        &mut tx,
        system,
        service,
        tool,
        Level::Service {
            inherit_connection: true,
        },
        State::Ask,
    )
    .await
    .unwrap();
    let view = serde_json::to_value(inherited).unwrap();
    assert_eq!(view["effective_state"], "ask");
    assert_eq!(view["connection_state"], "default");
    assert_eq!(view["local_override_count"], 1);
    assert_eq!(
        capabilities::resolve(&mut tx, sibling, service, tool)
            .await
            .unwrap()
            .effective_state,
        State::Enabled
    );
    assert_eq!(
        capabilities::resolve(&mut tx, system, service, prompt)
            .await
            .unwrap()
            .effective_state,
        State::Ask
    );

    let reset = write(
        &mut tx,
        system,
        service,
        tool,
        Level::Service {
            inherit_connection: false,
        },
        State::Default,
    )
    .await
    .unwrap();
    assert_eq!(reset.effective_state, State::Enabled);
    tx.rollback().await.unwrap();
}
