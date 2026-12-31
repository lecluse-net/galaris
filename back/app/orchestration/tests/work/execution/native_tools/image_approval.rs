use super::*;
use crate::{
    app::{
        image::generation::fixture::Portrait,
        mcp::native,
        messenger::{native_input, native_room},
        services::authorization_read::{self, Scope, notifications},
        orchestration::work::{execution::WaitingTool, native_read},
    },
    core::user::{self, Actor},
};

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_work_image_approval_returns_to_origin_and_remembers_the_exact_function()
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
    let owner = authorize_work(&mut tx, &claim)
        .await?
        .requester_user_id
        .unwrap();
    let role: i32 = sqlx::query_scalar("INSERT INTO roles(code) VALUES($1) RETURNING id")
        .bind(format!("media-{}", Uuid::new_v4()))
        .fetch_one(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO assignments(user_id,role_id,is_default) VALUES($1,$2,true)")
        .bind(owner)
        .bind(role)
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "INSERT INTO role_privileges(role_id,privilege_id) SELECT $1,id FROM privileges
         WHERE code IN ('WORK_EDIT','FILE_EDIT','PERMISSION_DECIDE','CHAT_SEND','CHAT_ACCESS')",
    )
    .bind(role)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO services(code,label,description,connection_schema)
         VALUES('multimedia','Media','','{}'),('file_sharing','Files','','{}'),('chat','Chat','','{}')
         ON CONFLICT(code) DO NOTHING",
    ).execute(&mut *tx).await?;
    sqlx::query(
        "INSERT INTO connections(agent_id,service_id,active)
         SELECT $1,id,true FROM services WHERE code IN ('multimedia','file_sharing','chat')",
    )
    .bind(agent)
    .execute(&mut *tx)
    .await?;
    let chat = native_room::lock_connection(&mut tx, agent).await?.unwrap();
    let origin = chat
        .create(&mut tx, owner, Some("Original"), None, false)
        .await?
        .unwrap();
    let other = chat
        .create(&mut tx, owner, Some("Recent"), None, false)
        .await?
        .unwrap();
    assert_ne!(origin, other);
    sqlx::query(
        "UPDATE work SET attempt_count=1,message_platform='internal',message_group_id=$2,
            messenger_connection_id=$3 WHERE id=$1",
    )
    .bind(claim.work_id)
    .bind(origin.to_string())
    .bind(chat.connection_id())
    .execute(&mut *tx)
    .await?;
    let actor = Actor {
        user: user::profile(&mut *tx, owner).await.unwrap(),
        role_id: Some(role),
        web_session: true,
        session_family: None,
        auth_version: 0,
        api_token_label: None,
        api_token_hash: None,
    };
    tx.commit().await?;
    let fixture = Portrait::start(
        &pool,
        agent,
        owner,
        Some((claim.work_id, claim.attempt_id, claim.run_id)),
    )
    .await?;
    let key = Encryption::from_master_key(Some("synthetic image permission test key"), false)?;
    let mut tx = pool.begin().await?;
    let definition = native::catalogue_with_key(&mut tx, &ctx, Some(&key))
        .await?
        .into_iter()
        .find(|def| def.name == "image_generate")
        .expect("image tool");
    fixture.check_catalogue_locks(&pool, &mut tx, &key).await?;
    let binding = &definition.binding;
    let call = EffectCall {
        operation_id: Uuid::new_v4(),
        turn_id: Uuid::new_v4(),
        tool_call_id: "generate".into(),
        tool_name: definition.name,
        policy: definition.policy,
        arguments: json!({"prompt":"Appearance, framing and atmosphere: Natural light",
            "destination":"file://","width":1024,"height":1024})
        .as_object()
        .unwrap()
        .clone(),
    };
    let Outcome::ApprovalRequired(ticket) =
        native::invoke_with_approval(&mut tx, &ctx, binding, &call, &key).await?
    else {
        panic!("missing image approval")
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
    sqlx::query("UPDATE work_attempts SET data=data||$2 WHERE id=$1")
        .bind(claim.attempt_id)
        .bind(json!({"native_wait":{"request_id":ticket,"record":record}}))
        .execute(&mut *tx)
        .await?;
    // An archived room or a room with a third participant must never
    // receive the prompt, even when it is the source of the Work.
    for archived in [true, false] {
        let mut private = tx.begin().await?;
        if archived {
            sqlx::query("UPDATE messenger_room_users SET archived=true WHERE room_id=$1")
                .bind(origin)
                .execute(&mut *private)
                .await?;
        } else {
            sqlx::query(
                "WITH guest AS (
                    INSERT INTO messenger_users(id, service_id, external_id, display_name, is_ai)
                    VALUES(gen_random_uuid(), $2, gen_random_uuid()::text, 'Visitor', false)
                    RETURNING id
                 ) INSERT INTO messenger_room_users(room_id, user_id, role)
                   SELECT $1,id,'member' FROM guest",
            )
            .bind(origin)
            .bind(chat.service_id())
            .execute(&mut *private)
            .await?;
        }
        Box::pin(notifications::deliver_in_test(&mut private, &key, ticket)).await?;
        let fallback: String = sqlx::query_scalar(
            "SELECT i.room_id FROM service_action_authorizations a
             JOIN messenger_interactions i ON i.id=a.interaction_id WHERE a.id=$1",
        )
        .bind(ticket)
        .fetch_one(&mut *private)
        .await?;
        assert_eq!(fallback, other.to_string());
        private.rollback().await?;
    }
    Box::pin(notifications::deliver_in_test(&mut tx, &key, ticket)).await?;
    let (interaction, room, options, count): (Uuid, Uuid, Vec<String>, i64) = sqlx::query_as(
        "SELECT i.id, m.messenger_room_id, ARRAY(SELECT item->>'id' FROM jsonb_array_elements(i.options) item ORDER BY 1),
          (SELECT count(*) FROM messenger_rooms r WHERE r.connection_id=i.connection_id)
         FROM service_action_authorizations a JOIN messenger_interactions i ON i.id=a.interaction_id
         JOIN messenger_messages m ON m.id::text=i.prompt_message_id AND i.room_id=m.messenger_room_id::text
         WHERE a.id=$1 AND a.status='pending' AND i.status='PENDING'",
    ).bind(ticket).fetch_one(&mut *tx).await?;
    assert_eq!((room, count), (origin, 2), "options: {options:?}");
    assert_eq!(options, ["allow", "allow_always", "deny", "deny_always"]);
    tx.commit().await?;
    let mut tx = pool.begin().await?;
    // The Chat answer can only pin the attempt linked to this reviewer's
    // prompt. Other rooms and users must leave the worker free to proceed.
    for (source, reviewer, available) in
        [(other, owner, true), (room, -1, true), (room, owner, false)]
    {
        crate::app::orchestration::work::execution::lock_chat_approval(&mut tx, source, interaction, reviewer)
            .await?;
        for (query, id) in [
            (
                "SELECT id FROM work WHERE id=$1 FOR SHARE SKIP LOCKED",
                claim.work_id,
            ),
            (
                "SELECT id FROM work_attempts WHERE id=$1 FOR SHARE SKIP LOCKED",
                claim.attempt_id,
            ),
        ] {
            assert_eq!(
                sqlx::query(query)
                    .bind(id)
                    .fetch_optional(&pool)
                    .await?
                    .is_some(),
                available
            );
        }
    }
    let target = native_input::text_target(&mut tx, origin, owner)
        .await?
        .unwrap();
    let pending = native_input::interaction_for_text(
        &mut tx,
        &target,
        None,
        "A new independent question",
        false,
    )
    .await?;
    assert!(
        pending.is_none(),
        "buttons must not capture an ordinary Chat turn"
    );
    let viewer = native_read::Scope {
        user: owner,
        global: false,
    };
    let ids = [claim.work_id];
    let state = native_read::activity(&mut tx, viewer, &ids).await?;
    assert_eq!(state[0]["operational"]["operational_state"], "WAITING");
    for (allow, always) in [(false, true), (true, false), (false, false), (true, true)] {
        let mut decision = tx.begin().await?;
        let answered = authorization_read::answer(
            &mut decision,
            Some(&key),
            Scope {
                viewer: owner,
                manage_all: false,
            },
            &actor,
            ticket,
            allow,
            always,
        )
        .await?;
        assert_eq!(answered, Some(true));
        let next = native::catalogue_with_key(&mut decision, &ctx, Some(&key))
            .await?
            .into_iter()
            .find(|def| def.name == "image_generate");
        assert_eq!(next.is_some(), allow || !always);
        let mode: String = sqlx::query_scalar(
            "SELECT coalesce(p.state,'ask') FROM service_action_authorizations a
             LEFT JOIN connection_function_state p ON p.connection_id=a.connection_id
               AND p.function_name=a.capability_name AND p.capability_kind='tool' WHERE a.id=$1",
        )
        .bind(ticket)
        .fetch_one(&mut *decision)
        .await?;
        assert_eq!(
            mode,
            if !always {
                "ask"
            } else if allow {
                "enabled"
            } else {
                "disabled"
            }
        );
        if !allow {
            // A permanent denial disables discovery immediately. The exact
            // parked call must still produce a verifiable refusal.
            assert!(
                native::prepare_dispatch(&mut decision, &ctx, binding, &call, ticket, &key)
                    .await?
                    .is_none()
            );
            let Outcome::Rejected(value) =
                native::resume(&mut decision, &ctx, binding, &call, ticket, &key).await?
            else {
                panic!("denied image dispatched")
            };
            native::verify_approved_receipt(
                &mut decision,
                &ctx,
                binding,
                &call,
                ticket,
                &key,
                &value,
            )
            .await?;
            assert!(
                native::verify_approved_receipt(
                    &mut decision,
                    &ctx,
                    binding,
                    &call,
                    ticket,
                    &key,
                    &json!("a forged success"),
                )
                .await
                .is_err()
            );
            let mut unrelated = call.clone();
            unrelated.operation_id = Uuid::new_v4();
            assert!(
                native::resume(&mut decision, &ctx, binding, &unrelated, ticket, &key,)
                    .await
                    .is_err()
            );
            assert_eq!(fixture.calls(), 0);
        }
        if allow && always {
            decision.commit().await?;
        } else {
            decision.rollback().await?;
        }
    }
    let job = native::prepare_dispatch(&mut tx, &ctx, binding, &call, ticket, &key)
        .await?
        .expect("remembering must not lose the parked call");
    let state = native_read::activity(&mut tx, viewer, &ids).await?;
    assert_eq!(state[0]["operational"]["operational_state"], "RUNNING");
    assert_eq!(state[0]["operational"]["waits"], json!([]));
    tx.commit().await?;
    assert_eq!(fixture.calls(), 0);
    job.execute(&pool, &key, CancellationToken::new()).await?;
    let mut tx = pool.begin().await?;
    let mut sealed = None;
    for _ in 0..2 {
        let Outcome::Completed(value) =
            native::resume(&mut tx, &ctx, binding, &call, ticket, &key).await?
        else {
            panic!("missing generated image")
        };
        assert!(value.to_string().contains("file://"));
        native::verify_approved_receipt(&mut tx, &ctx, binding, &call, ticket, &key, &value)
            .await?;
        if let Some(first) = &sealed {
            assert_eq!(first, &value);
        }
        sealed = Some(value);
    }
    tx.commit().await?;
    // Delivery must allow a sibling agent to reserve another approval and
    // read this agent's resources in the same transaction.
    let mut tx = pool.begin().await?;
    native::verify_approved_receipt(
        &mut tx, &ctx, binding, &call, ticket, &key, &sealed.unwrap(),
    ).await?;
    let mut sibling = pool.begin().await?;
    assert!(sqlx::query_scalar::<_, bool>(
        "SELECT pg_try_advisory_xact_lock(hashtextextended('galaris-service-approval-owner:' || $1::integer::text, 0))",
    ).bind(owner).fetch_one(&mut *sibling).await?);
    sqlx::query("SELECT id FROM public.agents WHERE id=$1 FOR SHARE NOWAIT")
        .bind(agent).fetch_one(&mut *sibling).await?;
    sibling.rollback().await?;
    assert_eq!(fixture.calls(), 1);
    let next = native::catalogue_with_key(&mut tx, &ctx, Some(&key))
        .await?
        .into_iter()
        .find(|def| def.name == "image_generate")
        .expect("remembered image tool");
    let mut second = call.clone();
    second.operation_id = Uuid::new_v4();
    second.turn_id = Uuid::new_v4();
    second.tool_call_id = "next".into();
    let Outcome::ApprovalRequired(permit) =
        native::invoke_with_approval(&mut tx, &ctx, &next.binding, &second, &key).await?
    else {
        panic!("missing sealed dispatch")
    };
    assert_ne!(permit, ticket);
    assert!(!native::pending(&mut tx, permit).await?);
    let automatic: bool = sqlx::query_scalar(
        "SELECT status='approved' AND interaction_id IS NULL AND notification_due_at IS NULL
           AND decision_source <> 'human' FROM service_action_authorizations WHERE id=$1",
    )
    .bind(permit)
    .fetch_one(&mut *tx)
    .await?;
    assert!(automatic);
    tx.rollback().await?;
    fixture.cleanup(&pool).await?;
    Ok(())
}
