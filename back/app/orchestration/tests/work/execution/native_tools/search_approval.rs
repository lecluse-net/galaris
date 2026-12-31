use super::*;
use crate::{
    app::{
        mcp::native,
        services::{
            authorization_read::{self, Scope},
            native_capabilities::search,
        },
        orchestration::work::execution::WaitingTool,
    },
    core::user::{Actor, Profile},
};
use std::sync::atomic::{AtomicUsize, Ordering};

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_work_search_web_approval_seals_one_request_and_rechecks_access()
-> Result<(), Box<dyn std::error::Error>> {
    crate::core::tls::install_default();
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = calls.clone();
    let app = axum::Router::new().route("/search",axum::routing::get(move |axum::extract::Query(args):axum::extract::Query<std::collections::HashMap<String,String>>| async move {
        counter.fetch_add(1,Ordering::SeqCst);
        assert_eq!(args["q"],"synthetic sample");
        axum::Json(json!({"results":[{"url":"https://example.invalid/synthetic","title":"Synthetic evidence"}]}))
    }));
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}/search", socket.local_addr()?);
    let server = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
    let result = search::with_test_endpoint(url, async {
        Box::pin(exercise(&calls, true, WorkDriver::Internal)).await?;
        Box::pin(exercise(&calls, false, WorkDriver::Internal)).await?;
        calls.store(0, Ordering::SeqCst);
        Box::pin(exercise(&calls, false, WorkDriver::ClaudeEmbedded)).await
    })
    .await;
    server.abort();
    result
}

async fn exercise(
    calls: &AtomicUsize,
    revoke: bool,
    driver: WorkDriver,
) -> Result<(), Box<dyn std::error::Error>> {
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let mut tx = pool.begin().await?;
    let (claim, lease_token) = seed_work(&mut tx, driver).await?;
    let ctx = Context::Work {
        claim: claim.clone(),
        lease_token,
    };
    let owner: i32 = sqlx::query_scalar(
        "UPDATE public.work SET attempt_count=1, data=data||'{\"language\":\"en\"}'::jsonb WHERE id=$1 RETURNING requester_user_id",
    )
    .bind(claim.work_id)
    .fetch_one(&mut *tx)
    .await?;
    let role: i32 = sqlx::query_scalar("INSERT INTO public.roles(code) VALUES($1) RETURNING id")
        .bind(format!("search-{}", Uuid::new_v4()))
        .fetch_one(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO public.assignments(user_id,role_id,is_default) VALUES($1,$2,true)")
        .bind(owner)
        .bind(role)
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "INSERT INTO public.role_privileges(role_id,privilege_id)
        SELECT $1,id FROM public.privileges WHERE code IN ('WORK_EDIT','PERMISSION_DECIDE')",
    )
    .bind(role)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO public.services(code,label,description,connection_schema)
        VALUES('browser','Browser','','{}') ON CONFLICT(code) DO NOTHING",
    )
    .execute(&mut *tx)
    .await?;
    let connection: i32 = sqlx::query_scalar(
        "INSERT INTO public.connections(agent_id,service_id,active)
        SELECT $1,id,true FROM public.services WHERE code='browser' RETURNING id",
    )
    .bind(claim.agent_id)
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query("INSERT INTO public.connection_function_state(connection_id,capability_kind,function_name,enabled,state)
        VALUES($1,'tool','search_web',true,'ask')").bind(connection).execute(&mut *tx).await?;
    let key = Encryption::from_master_key(Some("synthetic search web approval test key"), false)?;
    let name = "search_web";
    sqlx::query("UPDATE public.connection_function_state SET state='enabled'
                 WHERE connection_id=$1 AND function_name='search_web'")
        .bind(connection).execute(&mut *tx).await?;
    let direct = native::catalogue_with_key(&mut tx, &ctx, Some(&key))
        .await?.into_iter().find(|def| def.name == name).expect("enabled search");
    assert!(native::search::direct(&direct.binding));
    for args in [json!({}), json!({"query":"  "}), json!({"query":"test","endpoint":"other"})] {
        let missing = EffectCall {
            operation_id: Uuid::new_v4(),
            turn_id: Uuid::new_v4(),
            tool_call_id: "missing-query".into(),
            tool_name: name.into(),
            policy: direct.policy,
            arguments: args.as_object().unwrap().clone(),
        };
        let Err(error) = native::search::prepare(&mut tx, &ctx, &direct.binding, &missing).await else {
            panic!("invalid search reached provider preparation")
        };
        let Outcome::Rejected(message) = native::reject_preparation(
            &mut tx, &ctx, &direct.binding, &missing, error,
        ).await? else { panic!("missing local refusal") };
        native::verify_receipt_with_key(
            &mut tx, &ctx, &direct.binding, &missing, &message, Some(&key),
        ).await?;
    }
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    sqlx::query("UPDATE public.connection_function_state SET state='ask'
                 WHERE connection_id=$1 AND function_name='search_web'")
        .bind(connection).execute(&mut *tx).await?;
    let catalogue = if driver == WorkDriver::ClaudeEmbedded {
        sqlx::query("INSERT INTO public.connections (service_id,agent_id,active)
            SELECT id,$1,true FROM public.services WHERE code <> 'browser' AND
            (NOT can_disable OR code IN ('agent','service','project','process','skills','work','chat','memory','calendar','document','file_sharing','contact','goal','multimedia'))")
            .bind(claim.agent_id).execute(&mut *tx).await?;
        sqlx::query("DELETE FROM public.connection_function_state WHERE connection_id=$1 AND function_name='search_web'")
            .bind(connection).execute(&mut *tx).await?;
        Some(native::console::work::Grant::resolve(&mut tx, &ctx, &key).await?)
    } else {
        None
    };
    let definition = native::catalogue_with_key(&mut tx, &ctx, Some(&key))
        .await?
        .into_iter()
        .find(|def| def.name == name)
        .expect("Browser search with approval");
    let binding = &definition.binding;
    let call = EffectCall {
        operation_id: Uuid::new_v4(),
        turn_id: Uuid::new_v4(),
        tool_call_id: "web".into(),
        tool_name: name.into(),
        policy: definition.policy,
        arguments: json!({"query":"synthetic sample"})
            .as_object()
            .unwrap()
            .clone(),
    };
    let mut invalid = call.clone();
    invalid.arguments.clear();
    assert!(matches!(
        native::invoke_with_approval(&mut tx, &ctx, binding, &invalid, &key).await?,
        Outcome::Rejected(_)
    ));
    let Outcome::ApprovalRequired(ticket) =
        native::invoke_with_approval(&mut tx, &ctx, binding, &call, &key).await?
    else {
        panic!("missing search approval")
    };
    let held = WaitingTool {
        claim: claim.clone(),
        lease_token,
        inference_id: Uuid::new_v4(),
        request_id: ticket,
        requester: owner,
        binding: binding.clone(),
        call: call.clone(),
        continuation: Value::Null,
    };
    let record = key.encrypt(&serde_json::to_string(&held)?);
    sqlx::query("UPDATE public.work_attempts SET data=data||$2 WHERE id=$1")
        .bind(claim.attempt_id)
        .bind(json!({"native_wait":{"request_id":ticket,"record":record}}))
        .execute(&mut *tx)
        .await?;
    assert!(native::pending(&mut tx, ticket).await?);
    assert!(
        native::prepare_dispatch(&mut tx, &ctx, binding, &call, ticket, &key)
            .await?
            .is_none()
    );
    tx.commit().await?;
    let actor = Actor {
        user: Profile {
            id: owner,
            email: "work-approval@example.invalid".into(),
            display_name: None,
            language: None,
            document_open_mode: "default".into(),
            document_library_mode: "default".into(),
            is_active: true,
            invitation_pending: false,
            avatar_url: None,
            created_at: chrono::Utc::now(),
        },
        role_id: Some(role),
        web_session: true,
        session_family: None,
        auth_version: 0,
        api_token_label: None,
        api_token_hash: None,
    };
    let mut tx = pool.begin().await?;
    // A one-time answer and a remembered answer must authorize the same sealed
    // request. Neither may bypass a subsequent account revocation.
    assert_eq!(
        authorization_read::answer(
            &mut tx,
            Some(&key),
            Scope {
                viewer: owner,
                manage_all: false
            },
            &actor,
            ticket,
            true,
            !revoke,
        )
        .await?,
        Some(true)
    );
    let policy: String = sqlx::query_scalar(
        "SELECT state FROM connection_function_state WHERE connection_id=$1 AND function_name='search_web'",
    )
    .bind(connection)
    .fetch_one(&mut *tx)
    .await?;
    assert_eq!(policy, if revoke { "ask" } else { "enabled" });
    tx.commit().await?;
    let mut tx = pool.begin().await?;
    if let Some((grant, entries)) = catalogue {
        let (_, change) = grant
            .after_decision(&mut tx, &ctx, &key, &entries, &held)
            .await
            .expect("Claude approval transition");
        assert_eq!(change.is_some(), !revoke);
    }
    let mut changed = call.clone();
    changed
        .arguments
        .insert("query".into(), json!("unapproved query"));
    assert!(
        native::prepare_dispatch(&mut tx, &ctx, binding, &changed, ticket, &key)
            .await
            .is_err()
    );
    sqlx::query("UPDATE public.work SET data=data||'{\"language\":\"fr\"}'::jsonb WHERE id=$1")
        .bind(claim.work_id)
        .execute(&mut *tx)
        .await?;
    assert!(
        native::prepare_dispatch(&mut tx, &ctx, binding, &call, ticket, &key)
            .await
            .is_err()
    );
    tx.rollback().await?;
    let mut tx = pool.begin().await?;
    let job = native::prepare_dispatch(&mut tx, &ctx, binding, &call, ticket, &key)
        .await?
        .expect("approved search");
    tx.commit().await?;
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    if revoke {
        sqlx::query("UPDATE public.connections SET active=false WHERE id=$1")
            .bind(connection)
            .execute(&pool)
            .await?;
        assert!(
            job.execute(&pool, &key, CancellationToken::new())
                .await
                .is_err()
        );
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        sqlx::query("UPDATE public.connections SET active=true WHERE id=$1")
            .bind(connection)
            .execute(&pool)
            .await?;
        let mut tx = pool.begin().await?;
        assert!(
            native::prepare_dispatch(&mut tx, &ctx, binding, &call, ticket, &key)
                .await?
                .is_none()
        );
        let failed:bool = sqlx::query_scalar("SELECT status='failed' AND encrypted_receipt IS NULL AND encrypted_arguments IS NULL FROM public.service_action_authorizations WHERE id=$1")
            .bind(ticket).fetch_one(&mut *tx).await?;
        assert!(failed);
        tx.rollback().await?;
        return Ok(());
    }
    let result = job.execute(&pool, &key, CancellationToken::new()).await?;
    assert!(result.as_str().unwrap().contains("Synthetic evidence"));
    for _ in 0..2 {
        let mut tx = pool.begin().await?;
        assert!(
            native::prepare_dispatch(&mut tx, &ctx, binding, &call, ticket, &key)
                .await?
                .is_none()
        );
        let Outcome::Completed(value) =
            native::resume(&mut tx, &ctx, binding, &call, ticket, &key).await?
        else {
            panic!("lost search receipt")
        };
        assert_eq!(value, result);
        native::verify_approved_receipt(&mut tx, &ctx, binding, &call, ticket, &key, &value)
            .await?;
        tx.commit().await?;
    }
    let mut tx = pool.begin().await?;
    sqlx::query("UPDATE public.connections SET active=false WHERE id=$1")
        .bind(connection)
        .execute(&mut *tx)
        .await?;
    assert!(
        native::verify_approved_receipt(&mut tx, &ctx, binding, &call, ticket, &key, &result)
            .await
            .is_err()
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let terminal:bool=sqlx::query_scalar("SELECT status='completed' AND encrypted_receipt IS NOT NULL AND encrypted_arguments IS NULL FROM public.service_action_authorizations WHERE id=$1")
        .bind(ticket).fetch_one(&mut *tx).await?;
    assert!(terminal);
    tx.commit().await?;
    Ok(())
}
