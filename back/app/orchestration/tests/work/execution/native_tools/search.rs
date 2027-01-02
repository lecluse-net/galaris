use super::*;
use crate::app::{
    connection::capabilities::{self, Level, State},
    mcp::native,
    services::native_capabilities::search,
};

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_work_search_web_requires_one_enabled_browser_and_rechecks_after_revocation()
-> Result<(), Box<dyn std::error::Error>> {
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let mut tx = pool.begin().await?;
    let (claim, lease_token) = seed_work(&mut tx, WorkDriver::Internal).await?;
    let agent = claim.agent_id;
    sqlx::query("UPDATE public.work SET data = jsonb_set(data, '{language}', to_jsonb('fr'::text)) WHERE id = $1")
        .bind(claim.work_id)
        .execute(&mut *tx)
        .await?;
    let ctx = Context::Work { claim, lease_token };
    without_inherited_skills(&mut tx, &ctx, agent).await?;
    sqlx::query(
        "INSERT INTO public.services(code,label,description,connection_schema)
        VALUES('browser','Browser','','{}') ON CONFLICT(code) DO NOTHING",
    )
    .execute(&mut *tx)
    .await?;
    let (service, account): (i32, i32) = sqlx::query_as(
        "INSERT INTO public.connections(agent_id,service_id,active)
        SELECT $1,id,true FROM public.services WHERE code='browser' RETURNING service_id,id",
    )
    .bind(agent)
    .fetch_one(&mut *tx)
    .await?;
    let declaration = search::SEARCH_WEB.capability();
    capabilities::write(
        &mut tx,
        account,
        service,
        declaration,
        Level::Service {
            inherit_connection: true,
        },
        State::Default,
    )
    .await
    .expect("reset browser policy");
    assert_eq!(declaration.default, State::Ask);
    assert!(
        !catalogue(&mut tx, &ctx)
            .await?
            .iter()
            .any(|d| d.name == "search_web")
    );
    capabilities::write(
        &mut tx,
        account,
        service,
        declaration,
        Level::Connection,
        State::Enabled,
    )
    .await
    .expect("enable search on a single account");
    let definition = catalogue(&mut tx, &ctx)
        .await?
        .into_iter()
        .find(|d| d.name == "search_web")
        .expect("search in Work");
    assert_eq!(definition.policy, EffectPolicy::Read);
    let mut call = EffectCall {
        operation_id: Uuid::new_v4(),
        turn_id: Uuid::new_v4(),
        tool_call_id: "synthetic-search".into(),
        tool_name: "search_web".into(),
        arguments: json!({"query":"Synthetic","endpoint":"other"})
            .as_object()
            .unwrap()
            .clone(),
        policy: definition.policy,
    };
    assert!(matches!(
        native::search::prepare(&mut tx, &ctx, &definition.binding, &call).await,
        Err(InferenceError::InvalidRequest(_))
    ));
    call.arguments.remove("endpoint");
    let plan = search::with_test_endpoint(
        "http://127.0.0.1:1/search".into(),
        native::search::prepare(&mut tx, &ctx, &definition.binding, &call),
    )
    .await?;
    assert_eq!(plan.snapshot()["endpoint"], "http://127.0.0.1:1/search");
    assert_eq!(plan.snapshot()["locale"], "fr");
    let result = json!("Synthetic result");
    verify_receipt(&mut tx, &ctx, &definition.binding, &call, &result).await?;
    capabilities::write(
        &mut tx,
        account,
        service,
        declaration,
        Level::Service {
            inherit_connection: false,
        },
        State::Disabled,
    )
    .await
    .expect("disable service default");
    // The local override is authoritative until the connection inherits again.
    verify_receipt(&mut tx, &ctx, &definition.binding, &call, &result).await?;
    capabilities::write(
        &mut tx,
        account,
        service,
        declaration,
        Level::Connection,
        State::Default,
    )
    .await
    .expect("inherit the disabled service policy");
    assert!(matches!(
        verify_receipt(&mut tx, &ctx, &definition.binding, &call, &result).await,
        Err(InferenceError::Forbidden)
    ));
    tx.rollback().await?;
    Ok(())
}
