use super::*;
use crate::{
    app::{
        image::generation::fixture::Portrait,
        mcp::native,
        services::authorization_read::{self, Scope},
        orchestration::work::execution::WaitingTool,
    },
    core::user::{Actor, Profile},
};

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_work_portrait_approval_binds_caller_and_charges_one_attempt()
-> Result<(), Box<dyn std::error::Error>> {
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let mut tx = pool.begin().await?;
    let (claim, lease_token) = seed_work(&mut tx, WorkDriver::Internal).await?;
    let ctx = Context::Work {
        claim: claim.clone(),
        lease_token,
    };
    let agent = claim.agent_id;
    let (owner, title): (i32, i32) =
        sqlx::query_as("SELECT user_id,title_id FROM agents WHERE id=$1")
            .bind(agent)
            .fetch_one(&mut *tx)
            .await?;
    let peer: i32 = sqlx::query_scalar(
        "INSERT INTO agents(code,user_id,title_id,first_name,last_name)
         VALUES($1,$2,$3,'Synthetic','Portrait') RETURNING id",
    )
    .bind(format!("portrait-{}", Uuid::new_v4().simple()))
    .bind(owner)
    .bind(title)
    .fetch_one(&mut *tx)
    .await?;
    let role: i32 = sqlx::query_scalar("INSERT INTO roles(code) VALUES($1) RETURNING id")
        .bind(format!("portrait-{}", Uuid::new_v4()))
        .fetch_one(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO assignments(user_id,role_id,is_default) VALUES($1,$2,true)")
        .bind(owner)
        .bind(role)
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "INSERT INTO role_privileges(role_id,privilege_id) SELECT $1,id FROM privileges
        WHERE code IN ('TEAM_ACCESS','WORK_EDIT','AGENT_EDIT','PERMISSION_DECIDE')",
    )
    .bind(role)
    .execute(&mut *tx)
    .await?;
    let team: i32 = sqlx::query_scalar("INSERT INTO agent_groups(name) VALUES($1) RETURNING id")
        .bind(format!("Portrait {}", Uuid::new_v4()))
        .fetch_one(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO agent_teams(agent_id,team_id) VALUES($1,$3),($2,$3)")
        .bind(agent)
        .bind(peer)
        .bind(team)
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "INSERT INTO services(code,label,description,connection_schema)
             VALUES ('agent','Agent','','{}') ON CONFLICT(code) DO NOTHING",
    )
    .execute(&mut *tx)
    .await?;
    let connection: i32 = sqlx::query_scalar(
        "INSERT INTO connections(service_id,agent_id,active)
        SELECT id,$1,true FROM services WHERE code='agent' RETURNING id",
    )
    .bind(agent)
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO connection_params(connection_id,param_name,param_value)
        VALUES($1,'services.management_scope','team')",
    )
    .bind(connection)
    .execute(&mut *tx)
    .await?;
    sqlx::query("UPDATE work SET attempt_count=1 WHERE id=$1")
        .bind(claim.work_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;

    let fixture = Portrait::start(
        &pool,
        agent,
        owner,
        Some((claim.work_id, claim.attempt_id, claim.run_id)),
    )
    .await?;
    let key = Encryption::from_master_key(Some("synthetic image work key for testing"), false)?;
    let mut tx = pool.begin().await?;
    let name = "agent_avatar_generate";
    let definition = native::catalogue_with_key(&mut tx, &ctx, Some(&key))
        .await?
        .into_iter()
        .find(|def| def.name == name)
        .expect("enabled portrait profile");
    fixture.check_catalogue_locks(&pool, &mut tx, &key).await?;
    let binding = &definition.binding;
    let call = EffectCall {
        operation_id: Uuid::new_v4(),
        turn_id: Uuid::new_v4(),
        tool_call_id: "portrait".into(),
        tool_name: name.into(),
        policy: definition.policy,
        arguments: json!({"agent_id":peer,"instructions":"Natural light"})
            .as_object()
            .unwrap()
            .clone(),
    };
    let Outcome::ApprovalRequired(ticket) =
        native::invoke_with_approval(&mut tx, &ctx, binding, &call, &key).await?
    else {
        panic!("missing portrait approval")
    };
    let parked = WaitingTool {
        claim: claim.clone(),
        lease_token,
        inference_id: Uuid::new_v4(),
        request_id: ticket,
        requester: owner,
        binding: binding.clone(),
        call: call.clone(),
        continuation: Value::Null,
    };
    let record = key.encrypt(&serde_json::to_string(&parked)?);
    sqlx::query("UPDATE work_attempts SET data=data||$2 WHERE id=$1")
        .bind(claim.attempt_id)
        .bind(json!({"native_wait":{"request_id":ticket,"record":record}}))
        .execute(&mut *tx)
        .await?;
    assert!(native::pending(&mut tx, ticket).await?);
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
            false
        )
        .await?,
        Some(true)
    );
    tx.commit().await?;
    let mut tx = pool.begin().await?;
    // The human approved the sealed tool call. Neither a changed prompt
    // nor cancellation can acquire a physical permit.
    let mut changed = call.clone();
    changed
        .arguments
        .insert("instructions".to_owned(), json!("Different portrait"));
    assert!(
        native::prepare_dispatch(&mut tx, &ctx, binding, &changed, ticket, &key)
            .await
            .is_err()
    );
    sqlx::query("UPDATE public.work SET cancel_requested=true WHERE id=$1")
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
        .expect("approved portrait");
    tx.commit().await?;
    assert_eq!(fixture.calls(), 0);
    let mut duplicate = pool.begin().await?;
    assert!(
        native::prepare_dispatch(&mut duplicate, &ctx, binding, &call, ticket, &key)
            .await?
            .is_none()
    );
    duplicate.rollback().await?;
    let receipt = job.execute(&pool, &key, CancellationToken::new()).await?;
    assert_eq!(receipt["registered"], true);
    assert_eq!(receipt["agent_id"], peer);
    for _ in 0..2 {
        let mut tx = pool.begin().await?;
        let Outcome::Completed(value) =
            native::resume(&mut tx, &ctx, binding, &call, ticket, &key).await?
        else {
            panic!("approved portrait was lost")
        };
        let decoded: Value = serde_json::from_str(value.as_str().unwrap())?;
        assert_eq!(decoded, receipt);
        native::verify_approved_receipt(&mut tx, &ctx, binding, &call, ticket, &key, &value)
            .await?;
        tx.commit().await?;
    }
    fixture.verify(&pool, peer).await?;
    let parents:Vec<Value>=sqlx::query_scalar("SELECT e.payload#>'{producer,parent}' FROM public.llm_call_events e
        JOIN public.llm_calls c ON c.id=e.call_id WHERE c.work_attempt_id=$1 AND c.purpose='image.generation'")
        .bind(claim.attempt_id).fetch_all(&pool).await?;
    assert!(parents.len() >= 2);
    assert!(
        parents
            .iter()
            .all(|parent| *parent == json!({"call_id":claim.run_id,"attempt_id":claim.attempt_id}))
    );
    fixture.cleanup(&pool).await?;
    let mut tx = pool.begin().await?;
    sqlx::query("DELETE FROM service_action_authorizations WHERE id=$1 AND status='completed'")
        .bind(ticket)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM work WHERE id=$1")
        .bind(claim.work_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM connections WHERE id=$1")
        .bind(connection)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM agents WHERE id IN ($1,$2)")
        .bind(agent)
        .bind(peer)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM titles WHERE id=$1")
        .bind(title)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM agent_groups WHERE id=$1")
        .bind(team)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM assignments WHERE user_id=$1")
        .bind(owner)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM role_privileges WHERE role_id=$1")
        .bind(role)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM roles WHERE id=$1")
        .bind(role)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM users WHERE id=$1")
        .bind(owner)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}
