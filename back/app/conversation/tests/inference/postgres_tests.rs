#[path = "../support/inference/postgres_tests/pending.rs"]
mod pending;
#[path = "../support/inference/postgres_tests/sources.rs"]
pub(in crate::app::conversation) mod sources;

use super::{
    DeepClaim, DeepDriver, RoundClaim, authorize_deep, authorize_native_round_source,
    authorize_round,
};
use crate::{
    app::{
        conversation::execution::{NATIVE_TEXT_WORKER, OriginClaim},
        inference::contracts::{InferenceError, InferenceRequest, ModelParameters, Output},
        inference::{
            embedded_limit::{LimitError, enforce},
            store::InferenceAuthority,
        },
        conversation::execution_port::work::inference::{WorkClaim, WorkDriver, WorkStep, authorize_work, authorize_work_step},
    },
    core::{database, settings::Settings},
};
use serde_json::json;
use uuid::Uuid;

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_agent_origin_permissions_and_leases() -> Result<(), Box<dyn std::error::Error>> {
    crate::subscribe_agent_events();
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let mut transaction = pool.begin().await?;
    let tag = Uuid::new_v4().simple().to_string();
    let requester = sqlx::query_scalar::<_, i32>(
        "INSERT INTO public.users (email, hashed_password, is_active)
         VALUES ($1, 'synthetic', true) RETURNING id",
    )
    .bind(format!("origins-{tag}@example.invalid"))
    .fetch_one(&mut *transaction)
    .await?;
    let title = sqlx::query_scalar::<_, i32>(
        "INSERT INTO public.titles (label, gender) VALUES ('Synthetic', 'F') RETURNING id",
    )
    .fetch_one(&mut *transaction)
    .await?;
    let agent_id = sqlx::query_scalar::<_, i32>(
        "INSERT INTO public.agents (code, user_id, title_id, first_name, last_name)
         VALUES ($1, $2, $3, 'Synthetic', 'Agent') RETURNING id",
    )
    .bind(format!("origin-{tag}"))
    .bind(requester)
    .bind(title)
    .fetch_one(&mut *transaction)
    .await?;
    sqlx::query(
        "INSERT INTO public.services (code, label, description, connection_schema, created_at, updated_at)
         VALUES ('chat', 'Chat', 'Synthetic', '{}'::jsonb, now(), now())
         ON CONFLICT (code) DO NOTHING",
    ).execute(&mut *transaction).await?;
    let (connection, service) = sqlx::query_as::<_, (i32, i32)>(
        "INSERT INTO public.connections (service_id, agent_id, active)
         SELECT id, $1, true FROM public.services WHERE code = 'chat'
         RETURNING id, service_id",
    )
    .bind(agent_id)
    .fetch_one(&mut *transaction)
    .await?;
    let room = Uuid::new_v4();
    let sender = Uuid::new_v4();
    let message = Uuid::new_v4();
    let sender_external = format!("user:{requester}");
    sqlx::query(
        "INSERT INTO public.messenger_rooms (id, connection_id, external_id, label, kind, conversation_type)
         VALUES ($1, $2, $3, 'Synthetic room', 'direct', 'text')",
    ).bind(room).bind(connection).bind(&tag).execute(&mut *transaction).await?;
    sqlx::query(
        "INSERT INTO public.messenger_users (id, service_id, external_id, galaris_user_id)
         VALUES ($1, $2, $3, $4)",
    )
    .bind(sender)
    .bind(service)
    .bind(&sender_external)
    .bind(requester)
    .execute(&mut *transaction)
    .await?;
    sqlx::query("INSERT INTO public.messenger_room_users (room_id, user_id) VALUES ($1, $2)")
        .bind(room)
        .bind(sender)
        .execute(&mut *transaction)
        .await?;
    sqlx::query(
        "INSERT INTO public.messenger_messages
            (id, messenger_room_id, connection_id, service_id, remote_message_id, direction, platform,
             user_id, requester_user_id, messenger_user_id, text)
         VALUES ($1, $2, $3, $4, $5, 'inbound', 'internal', $6, $7, $8, 'Synthetic message')",
    ).bind(message).bind(room).bind(connection).bind(service).bind(&tag)
        .bind(&sender_external).bind(requester).bind(sender).execute(&mut *transaction).await?;

    let model_id = 17;
    let model_code = String::from("synthetic-chat");
    let round = RoundClaim {
        round_id: Uuid::new_v4(),
        attempt_id: Uuid::new_v4(),
        lease_token: Uuid::new_v4(),
        agent_id,
        model_id,
        model_code: model_code.clone(),
        reasoning_effort: None,
        request_limit: Some(5),
    };
    let mut model_binding = json!({
        "model_id": model_id, "model_code": model_code, "reasoning_effort": null, "request_limit": 5,
    });
    sqlx::query(
        "INSERT INTO public.conversation_rounds
            (id, room_id, requester_user_id, status, lease_token, lease_expires_at, attempt_count)
         VALUES ($1, $2, $3, 'RUNNING', $4, clock_timestamp() + interval '10 minutes', 1)",
    )
    .bind(round.round_id)
    .bind(room)
    .bind(requester)
    .bind(round.lease_token)
    .execute(&mut *transaction)
    .await?;
    sqlx::query(
        "INSERT INTO public.conversation_round_attempts
            (id, round_id, attempt_number, worker_id, lease_token, inference_admission)
         VALUES ($1, $2, 1, 'synthetic', $3, $4)",
    )
    .bind(round.attempt_id)
    .bind(round.round_id)
    .bind(round.lease_token)
    .bind(&model_binding)
    .execute(&mut *transaction)
    .await?;
    sqlx::query(
        "INSERT INTO public.conversation_round_messages (round_id, message_id, role, sequence)
         VALUES ($1, $2, 'input', 1)",
    )
    .bind(round.round_id)
    .bind(message)
    .execute(&mut *transaction)
    .await?;
    let authority = authorize_round(&mut transaction, &round).await?;
    assert_eq!(authority.requester_user_id, Some(requester));
    assert_eq!(authority.room_id, room);
    Box::pin(assert_directory_boundaries(
        &mut transaction,
        &round,
        requester,
        room,
        service,
    ))
    .await?;
    assert_eq!(authority.request_limit, round.request_limit);
    assert_eq!(
        authority.correlation_ref,
        format!("round:{}:attempt:{}", round.round_id, round.attempt_id)
    );
    let mut wrong_round = round.clone();
    wrong_round.lease_token = Uuid::new_v4();
    assert!(matches!(
        authorize_round(&mut transaction, &wrong_round).await,
        Err(InferenceError::Forbidden)
    ));

    let deep = DeepClaim {
        session_id: Uuid::new_v4(),
        submission_id: Uuid::new_v4(),
        lease_token: Uuid::new_v4(),
        agent_id,
        model_id,
        model_code: model_code.clone(),
        reasoning_effort: None,
        request_limit: Some(5),
        driver: DeepDriver::ClaudeEmbedded,
    };
    sqlx::query(
        "INSERT INTO public.deep_sessions (id, room_id, agent_id, requester_user_id, driver_code, target)
         VALUES ($1, $2, $3, $4, 'claude_embedded', $5)",
    )
    .bind(deep.session_id).bind(room).bind(agent_id).bind(requester)
    .bind(json!({
        "provider_code": "claude_embedded", "target_ref": format!("agent:{agent_id}:driver:claude_embedded"),
        "transport": "embedded", "ready": true, "revision": "",
    })).execute(&mut *transaction).await?;
    model_binding["claim"] = json!(deep.lease_token);
    sqlx::query(
        "INSERT INTO public.deep_submissions
            (id, session_id, message_id, state, last_sequence, lease_token, lease_until, inference_admission)
         VALUES ($1, $2, $3, 'running', 0, $4, clock_timestamp() + interval '10 minutes', $5)",
    ).bind(deep.submission_id).bind(deep.session_id).bind(message).bind(deep.lease_token).bind(&model_binding)
        .execute(&mut *transaction).await?;
    let authority = authorize_deep(&mut transaction, &deep, None).await?;
    assert_eq!(authority.requester_user_id, Some(requester));
    assert_eq!(
        authority.correlation_ref,
        format!("deep:{}:submission:{}", deep.session_id, deep.submission_id)
    );
    enforce(
        &mut transaction,
        deep.submission_id,
        agent_id,
        deep.origin(),
        "conversation.deep",
        Some(1),
    )
    .await
    .expect("one provider call remains");
    sqlx::query(
        "INSERT INTO public.llm_calls (
            id, agent_run_id, deep_session_id, deep_submission_id, agent_id, purpose,
            provider_name, requested_model, effective_model, status, stream, request_messages,
            prompt, system_prompt, response_text, reasoning, tool_calls, usage,
            input_tokens, output_tokens, total_tokens, cache_read_tokens, cache_write_tokens,
            reasoning_tokens, duration, started_at, created_at, updated_at, deleted_at
         ) VALUES ($1, $2, $3, $2, $4, 'conversation.deep', 'Synthetic', 'synthetic', 'synthetic',
              'completed', true, '[]', '', '', '', '', '[]', '{}', 0, 0, 0, 0, 0, 0, 0,
              now(), now(), now(), now())",
    )
    .bind(Uuid::new_v4())
    .bind(deep.submission_id)
    .bind(deep.session_id)
    .bind(agent_id)
    .execute(&mut *transaction)
    .await?;
    assert_eq!(
        enforce(
            &mut transaction,
            deep.submission_id,
            agent_id,
            deep.origin(),
            "conversation.deep",
            Some(1),
        )
        .await,
        Err(LimitError::Exhausted),
        "archiving a physical call must not restore its budget",
    );
    sqlx::query("UPDATE public.deep_submissions SET stop_requested = true WHERE id = $1")
        .bind(deep.submission_id)
        .execute(&mut *transaction)
        .await?;
    assert!(matches!(
        authorize_deep(&mut transaction, &deep, None).await,
        Err(InferenceError::Forbidden)
    ));

    let work_lease = Uuid::new_v4();
    let work = WorkClaim {
        work_id: Uuid::new_v4(),
        attempt_id: Uuid::new_v4(),
        run_id: Uuid::new_v4(),
        agent_id,
        model_id,
        model_code,
        reasoning_effort: None,
        executor_profile_effort: Some("standard".into()),
        request_limit: Some(5),
        driver: WorkDriver::ClaudeEmbedded,
    };
    let work_binding = json!({
        "request_run_id": work.run_id, "driver_code": "claude_embedded", "model_id": model_id,
        "model_code": work.model_code, "reasoning_effort": null, "executor_profile_effort": "standard",
        "request_limit": 5,
    });
    sqlx::query(
        "INSERT INTO public.work
             (id, label, ai, cost, agent_id, requester_user_id, status, lease_token, lease_expires_at, data)
         VALUES ($1, 'Synthetic goal', true, 0, $2, $3, 'EXEC', $4,
                 clock_timestamp() + interval '10 minutes', $5)",
    ).bind(work.work_id).bind(agent_id).bind(requester).bind(work_lease)
        .bind(json!({"_agent_run_identity": work_binding})).execute(&mut *transaction).await?;
    sqlx::query(
        "INSERT INTO public.work_attempts (id, work_id, attempt_number, phase, status, worker_id, lease_token, data)
         VALUES ($1, $2, 1, 'EXEC', 'CLAIMED', 'synthetic', $3, $4)",
    ).bind(work.attempt_id).bind(work.work_id).bind(work_lease)
        .bind(json!({"agent_run": work_binding})).execute(&mut *transaction).await?;
    let authority = authorize_work(&mut transaction, &work).await?;
    assert_eq!(authority.requester_user_id, Some(requester));
    assert_eq!(authority.lease_token, work_lease);
    assert_eq!(authority.request_limit, work.request_limit);
    assert_eq!(
        authority.correlation_ref,
        format!("work:{}:attempt:{}", work.work_id, work.attempt_id)
    );
    sqlx::query("UPDATE public.work SET lease_expires_at = clock_timestamp() WHERE id = $1")
        .bind(work.work_id)
        .execute(&mut *transaction)
        .await?;
    assert!(matches!(
        authorize_work(&mut transaction, &work).await,
        Err(InferenceError::Forbidden)
    ));

    let dispatch = WorkClaim {
        work_id: Uuid::new_v4(),
        attempt_id: Uuid::new_v4(),
        run_id: Uuid::new_v4(),
        executor_profile_effort: None,
        request_limit: Some(3),
        driver: WorkDriver::Internal,
        ..work.clone()
    };
    let dispatch_lease = Uuid::new_v4();
    let dispatch_binding = json!({
        "work_step": "dispatch", "work_id": dispatch.work_id, "attempt_id": dispatch.attempt_id,
        "request_run_id": dispatch.run_id, "driver_code": "internal", "model_id": dispatch.model_id,
        "model_code": dispatch.model_code, "reasoning_effort": null, "executor_profile_effort": null,
        "request_limit": 3,
    });
    sqlx::query(
        "INSERT INTO public.work
             (id,label,ai,cost,agent_id,requester_user_id,status,lease_owner,lease_token,lease_expires_at,data)
         VALUES ($1,'Synthetic route',false,0,$2,$3,'CREATE','rust-task-text',$4,
                 clock_timestamp()+interval '10 minutes',$5)",
    ).bind(dispatch.work_id).bind(agent_id).bind(requester).bind(dispatch_lease)
        .bind(json!({"_agent_run_identity": dispatch_binding})).execute(&mut *transaction).await?;
    sqlx::query(
        "INSERT INTO public.work_attempts (id,work_id,attempt_number,phase,status,worker_id,lease_token,data)
         VALUES ($1,$2,1,'CREATE','CLAIMED','rust-task-text',$3,$4)",
    ).bind(dispatch.attempt_id).bind(dispatch.work_id).bind(dispatch_lease)
        .bind(json!({"agent_run": dispatch_binding})).execute(&mut *transaction).await?;
    let authority = authorize_work_step(&mut transaction, &dispatch, WorkStep::Dispatch).await?;
    assert_eq!(authority.lease_token, dispatch_lease);
    assert_eq!(authority.request_limit, Some(3));
    assert!(matches!(
        authorize_work(&mut transaction, &dispatch).await,
        Err(InferenceError::Forbidden)
    ));
    assert_eq!(
        enforce(
            &mut transaction,
            dispatch.run_id,
            agent_id,
            dispatch.origin(),
            "agent.dispatch",
            authority.request_limit,
        )
        .await,
        Ok(())
    );
    sqlx::query(
        "UPDATE public.work_attempts SET worker_id = 'synthetic-python-scheduler' WHERE id = $1",
    )
    .bind(dispatch.attempt_id)
    .execute(&mut *transaction)
    .await?;
    assert!(matches!(
        authorize_work_step(&mut transaction, &dispatch, WorkStep::Dispatch).await,
        Err(InferenceError::Forbidden)
    ));

    let another_manager = sqlx::query_scalar::<_, i32>(
        "INSERT INTO public.users (email, hashed_password, is_active)
         VALUES ($1, 'synthetic', true) RETURNING id",
    )
    .bind(format!("origins-other-{tag}@example.invalid"))
    .fetch_one(&mut *transaction)
    .await?;
    sqlx::query("UPDATE public.agents SET user_id = $1 WHERE id = $2")
        .bind(another_manager)
        .bind(agent_id)
        .execute(&mut *transaction)
        .await?;
    assert!(matches!(
        authorize_round(&mut transaction, &round).await,
        Err(InferenceError::Forbidden)
    ));
    let role =
        sqlx::query_scalar::<_, i32>("INSERT INTO public.roles (code) VALUES ($1) RETURNING id")
            .bind(format!("origins-{tag}"))
            .fetch_one(&mut *transaction)
            .await?;
    sqlx::query(
        "INSERT INTO public.role_privileges (role_id, privilege_id)
         SELECT $1, id FROM public.privileges WHERE code = 'AGENT_MANAGE_ALL'",
    )
    .bind(role)
    .execute(&mut *transaction)
    .await?;
    sqlx::query(
        "INSERT INTO public.assignments (user_id, role_id, is_default) VALUES ($1, $2, false)",
    )
    .bind(requester)
    .bind(role)
    .execute(&mut *transaction)
    .await?;
    assert!(authorize_round(&mut transaction, &round).await.is_ok());
    sqlx::query("UPDATE public.assignments SET deleted_at = clock_timestamp() WHERE user_id = $1 AND role_id = $2")
        .bind(requester)
        .bind(role)
        .execute(&mut *transaction)
        .await?;
    assert!(matches!(
        authorize_round(&mut transaction, &round).await,
        Err(InferenceError::Forbidden)
    ));

    let team = sqlx::query_scalar::<_, i32>(
        "INSERT INTO public.agent_groups (name) VALUES ('Synthetic team') RETURNING id",
    )
    .fetch_one(&mut *transaction)
    .await?;
    sqlx::query("INSERT INTO public.agent_teams (agent_id, team_id) VALUES ($1, $2)")
        .bind(agent_id)
        .bind(team)
        .execute(&mut *transaction)
        .await?;
    sqlx::query("INSERT INTO public.team_users (team_id, user_id) VALUES ($1, $2)")
        .bind(team)
        .bind(requester)
        .execute(&mut *transaction)
        .await?;
    assert!(authorize_round(&mut transaction, &round).await.is_ok());
    sqlx::query("UPDATE public.agent_groups SET deleted_at = clock_timestamp() WHERE id = $1")
        .bind(team)
        .execute(&mut *transaction)
        .await?;
    assert!(matches!(
        authorize_round(&mut transaction, &round).await,
        Err(InferenceError::Forbidden)
    ));
    sqlx::query("UPDATE public.agents SET user_id = $1 WHERE id = $2")
        .bind(requester)
        .bind(agent_id)
        .execute(&mut *transaction)
        .await?;
    // Generic authorization and a journal-line requester are not evidence of
    // the authenticated native input path.
    assert!(authorize_round(&mut transaction, &round).await.is_ok());
    assert!(
        authorize_native_round_source(&mut transaction, &round)
            .await?
            .is_none()
    );

    let locator = format!("chat:direct:{agent_id}:{requester}:{room}");
    sqlx::query("UPDATE public.messenger_rooms SET external_id = $2 WHERE id = $1")
        .bind(room)
        .bind(locator.as_str())
        .execute(&mut *transaction)
        .await?;
    sqlx::query(
        "UPDATE public.messenger_room_users SET role = 'owner' WHERE room_id = $1 AND user_id = $2",
    )
    .bind(room)
    .bind(sender)
    .execute(&mut *transaction)
    .await?;
    let agent_identity = Uuid::new_v4();
    sqlx::query("INSERT INTO public.messenger_users (id, service_id, external_id, agent_id, is_ai) VALUES ($1, $2, $3, $4, true)")
        .bind(agent_identity)
        .bind(service)
        .bind(format!("agent:{agent_id}"))
        .bind(agent_id)
        .execute(&mut *transaction)
        .await?;
    sqlx::query("INSERT INTO public.messenger_room_users (room_id, user_id, role) VALUES ($1, $2, 'member')")
        .bind(room)
        .bind(agent_identity)
        .execute(&mut *transaction)
        .await?;
    sqlx::query("UPDATE public.messenger_messages SET status = 'admitted', sender_messenger_user_id = $2, created_by = $3, room_id = $4 WHERE id = $1")
        .bind(message).bind(sender).bind(requester).bind(&locator).execute(&mut *transaction).await?;
    sqlx::query("UPDATE public.conversation_rounds SET lease_owner = $2 WHERE id = $1")
        .bind(round.round_id)
        .bind(NATIVE_TEXT_WORKER)
        .execute(&mut *transaction)
        .await?;
    sqlx::query("UPDATE public.conversation_round_attempts SET worker_id = $2 WHERE id = $1")
        .bind(round.attempt_id)
        .bind(NATIVE_TEXT_WORKER)
        .execute(&mut *transaction)
        .await?;

    assert!(
        authorize_native_round_source(&mut transaction, &round)
            .await?
            .is_none()
    );
    sqlx::query(
        "INSERT INTO public.role_privileges (role_id, privilege_id)
         SELECT $1, id FROM public.privileges WHERE code = 'CHAT_SEND'",
    )
    .bind(role)
    .execute(&mut *transaction)
    .await?;
    sqlx::query(
        "UPDATE public.assignments SET deleted_at = NULL WHERE user_id = $1 AND role_id = $2",
    )
    .bind(requester)
    .bind(role)
    .execute(&mut *transaction)
    .await?;
    let proof = authorize_native_round_source(&mut transaction, &round)
        .await?
        .expect("the live native Chat owner authorized the message");
    assert_eq!(proof.requester(), requester);
    assert_eq!(proof.llm_id(), round.model_id);
    assert_eq!(proof.round_id(), round.round_id);
    let mut request = InferenceRequest {
        run_id: round.round_id,
        origin: round.origin(),
        llm_id: round.model_id,
        purpose: "conversation.text".to_owned(),
        prompt: "Synthetic message".to_owned(),
        system_prompt: String::new(),
        history: Vec::new(),
        parameters: ModelParameters::default(),
        output: Output::Text,
        deadline_seconds: None,
    };
    assert!(proof.permits(&request));
    let mut journal = InferenceAuthority {
        requester_user_id: Some(requester),
        source_kind: Some("conversation".into()),
        source_id: Some(format!(
            "round:{}:attempt:{}",
            round.round_id, round.attempt_id
        )),
        conversation_input_id: Some(message),
        origin_claim: Some(serde_json::to_value(OriginClaim::Round(round.clone()))?),
        ..Default::default()
    };
    assert!(proof.matches_journal(round.attempt_id, &journal, Some(agent_id), &request));
    journal.conversation_input_id = Some(Uuid::new_v4());
    assert!(!proof.matches_journal(round.attempt_id, &journal, Some(agent_id), &request));
    journal.conversation_input_id = Some(message);
    journal.origin_claim.as_mut().unwrap()["lease_token"] = json!(Uuid::new_v4());
    assert!(!proof.matches_journal(round.attempt_id, &journal, Some(agent_id), &request));
    request.llm_id += 1;
    assert!(!proof.permits(&request));
    let latest = proof.recheck(&mut transaction).await?;
    assert!(proof.same_source(&latest));
    assert_eq!(latest.lease_until(), proof.lease_until());

    // Older direct rooms predate the UUID suffix. Both journal locators must
    // still identify this agent and owner, with no arbitrary suffix.
    for (address, allowed) in [
        (format!("chat:direct:{agent_id}:{another_manager}"), false),
        (format!("chat:direct:{agent_id}:{requester}:{}", Uuid::new_v4()), false),
        (format!("chat:direct:{agent_id}:{requester}"), true),
    ] {
        sqlx::query("UPDATE public.messenger_rooms SET external_id = $2 WHERE id = $1")
            .bind(room)
            .bind(&address)
            .execute(&mut *transaction)
            .await?;
        sqlx::query("UPDATE public.messenger_messages SET room_id = $2 WHERE id = $1")
            .bind(message)
            .bind(&address)
            .execute(&mut *transaction)
            .await?;
        assert_eq!(
            authorize_native_round_source(&mut transaction, &round)
                .await?
                .is_some(),
            allowed,
            "direct room {address}"
        );
    }

    sqlx::query("UPDATE public.messenger_messages SET created_by = $2 WHERE id = $1")
        .bind(message)
        .bind(another_manager)
        .execute(&mut *transaction)
        .await?;
    assert!(authorize_round(&mut transaction, &round).await.is_ok());
    assert!(
        authorize_native_round_source(&mut transaction, &round)
            .await?
            .is_none()
    );
    assert!(matches!(
        proof.recheck(&mut transaction).await,
        Err(InferenceError::ConnectionDenied)
    ));
    sqlx::query("UPDATE public.messenger_messages SET created_by = $2 WHERE id = $1")
        .bind(message)
        .bind(requester)
        .execute(&mut *transaction)
        .await?;
    sqlx::query("UPDATE public.assignments SET deleted_at = clock_timestamp() WHERE user_id = $1 AND role_id = $2")
        .bind(requester).bind(role).execute(&mut *transaction).await?;
    assert!(
        authorize_native_round_source(&mut transaction, &round)
            .await?
            .is_none()
    );
    sqlx::query(
        "UPDATE public.assignments SET deleted_at = NULL WHERE user_id = $1 AND role_id = $2",
    )
    .bind(requester)
    .bind(role)
    .execute(&mut *transaction)
    .await?;
    let round_expiry: chrono::DateTime<chrono::Utc> = sqlx::query_scalar(
        "UPDATE public.conversation_rounds SET lease_expires_at = clock_timestamp()
         WHERE id = $1 RETURNING lease_expires_at",
    )
    .bind(round.round_id)
    .fetch_one(&mut *transaction)
    .await?;
    assert!(round_expiry < proof.lease_until());
    assert!(matches!(
        authorize_native_round_source(&mut transaction, &round).await,
        Err(InferenceError::Forbidden)
    ));
    sqlx::query("UPDATE public.conversation_rounds SET lease_expires_at = $2 WHERE id = $1")
        .bind(round.round_id)
        .bind(proof.lease_until())
        .execute(&mut *transaction)
        .await?;
    sqlx::query("DELETE FROM public.messenger_room_users WHERE room_id = $1 AND user_id = $2")
        .bind(room)
        .bind(sender)
        .execute(&mut *transaction)
        .await?;
    assert!(matches!(
        authorize_round(&mut transaction, &round).await,
        Err(InferenceError::Forbidden)
    ));
    transaction.rollback().await?;
    Ok(())
}

/// Even a principal with broader Work privileges cannot reuse them in Chat.
/// The room, live round, requester and account must all still match on reuse.
async fn assert_directory_boundaries(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    round: &RoundClaim,
    requester: i32,
    room: Uuid,
    service: i32,
) -> Result<(), Box<dyn std::error::Error>> {
    use crate::app::{
        conversation::execution_port::checkpoint::effects::{EffectCall, EffectPolicy},
        conversation::mcp_port::native::{self, Context, Outcome},
    };
    use crate::core::crypto::Encryption;
    use sqlx::Acquire;
    let mut probe = tx.begin().await?;
    let ctx = Context::Conversation {
        terminal_at: None,
        claim: round.clone(),
        requester,
    };
    let encryption =
        Encryption::from_master_key(Some("synthetic round test encryption key"), false)?;
    let mut account = None;
    for code in ["agent", "contact", "service", "work", "skills"] {
        sqlx::query("INSERT INTO public.services(code,label,description,connection_schema) VALUES($1,$1,'','{}') ON CONFLICT(code) DO NOTHING")
            .bind(code).execute(&mut *probe).await?;
        let id: i32 = sqlx::query_scalar(
            "INSERT INTO public.connections(service_id,agent_id,active)
            SELECT id,$1,true FROM public.services WHERE code=$2 RETURNING id",
        )
        .bind(round.agent_id)
        .bind(code)
        .fetch_one(&mut *probe)
        .await?;
        if code == "agent" {
            account = Some(id)
        }
    }
    let entries = native::catalogue_with_approval(&mut probe, &ctx).await?;
    let mut names: Vec<_> = entries
        .iter()
        .filter(|d| {
            !(d.name.starts_with("skill_")
                && d.name.ends_with("_read_file")
                && d.policy == EffectPolicy::Read)
        })
        .map(|d| d.name.as_str())
        .collect();
    names.sort_unstable();
    assert_eq!(
        names,
        [
            "agent_get",
            "agent_list",
            "contact_get",
            "contact_list",
            "services_list",
            "skill_read",
            "skills_list",
            "team_list",
            "team_members",
            "work_get",
            "work_list"
        ]
    );
    let permit = &entries
        .iter()
        .find(|d| d.name == "team_list")
        .unwrap()
        .binding;
    let call = EffectCall {
        turn_id: Uuid::new_v4(),
        operation_id: Uuid::new_v4(),
        tool_call_id: "round-directory".into(),
        tool_name: "team_list".into(),
        arguments: Default::default(),
        policy: EffectPolicy::Read,
    };
    let Outcome::Completed(value) =
        native::invoke_with_approval(&mut probe, &ctx, permit, &call, &encryption).await?
    else {
        panic!()
    };
    native::verify_receipt(&mut probe, &ctx, permit, &call, &value).await?;
    // Recovery can recheck sealed reads after an on-time completion's lease expires.
    {
        use crate::app::conversation::execution::directory;
        let mut recovery = probe.begin().await?;
        let expiry: chrono::DateTime<chrono::Utc> = sqlx::query_scalar(
            "UPDATE conversation_rounds SET lease_expires_at=clock_timestamp()
             WHERE id=$1 RETURNING lease_expires_at",
        )
        .bind(round.round_id)
        .fetch_one(&mut *recovery)
        .await?;
        let receipt = native::ToolReceipt {
            call: call.clone(),
            binding: permit.clone(),
            content: value.clone(),
            rejected: false,
            approval: None,
            catalogue_change: None,
            observed_references: None, memory_query: None,
            attachment: None,
        };
        let sealed = serde_json::to_string(&(round, requester, [receipt]))?;
        let proof = json!(encryption.encrypt(&sealed));
        let origin = OriginClaim::Round(round.clone());
        let completed = expiry - chrono::TimeDelta::microseconds(1);
        assert!(native::verify_receipt(&mut recovery, &ctx, permit, &call, &value).await.is_err());
        assert!(Box::pin(directory::verify(
            &mut recovery, &origin, Some(requester), &proof, Some(&encryption), expiry,
        )).await.is_err());
        Box::pin(directory::verify(
            &mut recovery, &origin, Some(requester), &proof, Some(&encryption), completed,
        ))
            .await.expect("on-time receipt remains valid after expiry");
        sqlx::query("UPDATE conversation_rounds SET lease_token=gen_random_uuid() WHERE id=$1")
            .bind(round.round_id).execute(&mut *recovery).await?;
        assert!(Box::pin(directory::verify(
            &mut recovery, &origin, Some(requester), &proof, Some(&encryption), completed,
        )).await.is_err());
        recovery.rollback().await?;
    }
    Box::pin(pending::check(&mut probe,&ctx,&call,round.agent_id,requester,room)).await?;
    sources::check(&mut probe, &ctx, &call, round.agent_id, requester).await?;
    Box::pin(crate::app::calendar::mcp::tests::check(
        &mut probe,
        &ctx,
        round.agent_id,
        &encryption,
    ))
    .await?;
    // Agent discovery needs no management grant. Team membership for
    // another managed agent needs both delegation and the manager's rights.
    {
        let mut reads = probe.begin().await?;
        let target: i32 = sqlx::query_scalar(
            "INSERT INTO public.agents(code,user_id,title_id,first_name,last_name)
             SELECT $1,user_id,title_id,'Another','Agent' FROM public.agents WHERE id=$2 RETURNING id",
        )
        .bind(format!("related-{}", Uuid::new_v4()))
        .bind(round.agent_id)
        .fetch_one(&mut *reads)
        .await?;
        let mut lookup = call.clone();
        lookup.tool_name = "agent_get".into();
        lookup.arguments.insert("agent_id".into(), json!(target));
        let profile = &entries
            .iter()
            .find(|d| d.name == "agent_get")
            .unwrap()
            .binding;
        let Outcome::Completed(value) = native::invoke(&mut reads, &ctx, profile, &lookup).await?
        else {
            panic!("missing profile")
        };
        assert!(
            value
                .as_str()
                .unwrap()
                .contains(&format!("galaris://agent/{target}"))
        );
        native::verify_receipt(&mut reads, &ctx, profile, &lookup, &value).await?;
        let role: i32 =
            sqlx::query_scalar("INSERT INTO public.roles(code) VALUES($1) RETURNING id")
                .bind(format!("discovery-{}", Uuid::new_v4()))
                .fetch_one(&mut *reads)
                .await?;
        sqlx::query(
            "INSERT INTO public.role_privileges(role_id,privilege_id)
            SELECT $1,id FROM public.privileges WHERE code IN ('AGENT_EDIT','TEAM_ACCESS')",
        )
        .bind(role)
        .execute(&mut *reads)
        .await?;
        sqlx::query(
            "INSERT INTO public.assignments(user_id,role_id,is_default) VALUES($1,$2,true)",
        )
        .bind(requester)
        .bind(role)
        .execute(&mut *reads)
        .await?;
        sqlx::query(
            "INSERT INTO public.connection_params(connection_id,param_name,param_value)
                     VALUES($1,'services.management_scope','all')",
        )
        .bind(account.unwrap())
        .execute(&mut *reads)
        .await?;
        let defs = native::catalogue(&mut reads, &ctx).await?;
        let team = &defs
            .iter()
            .find(|d| d.name == "agent_team_list")
            .expect("delegation")
            .binding;
        lookup.tool_name = "agent_team_list".into();
        let Outcome::Completed(value) = native::invoke(&mut reads, &ctx, team, &lookup).await?
        else {
            panic!("missing memberships")
        };
        assert_eq!(value["agent_id"], target);
        native::verify_receipt(&mut reads, &ctx, team, &lookup, &value).await?;
        sqlx::query("DELETE FROM public.role_privileges WHERE role_id=$1")
            .bind(role)
            .execute(&mut *reads)
            .await?;
        assert!(
            native::verify_receipt(&mut reads, &ctx, team, &lookup, &value)
                .await
                .is_err()
        );
        reads.rollback().await?;
    }
    // The conversation can inspect its own tool set without having an
    // administrative delegation. Listing accounts requires a separate grant.
    {
        let mut reads = probe.begin().await?;
        let account: i32 = sqlx::query_scalar(
            "SELECT c.id FROM public.connections c JOIN public.services s ON s.id=c.service_id
             WHERE c.agent_id=$1 AND s.code='service' AND c.active",
        )
        .bind(round.agent_id)
        .fetch_one(&mut *reads)
        .await?;
        sqlx::query(
            "INSERT INTO public.connection_params(connection_id,param_name,param_value)
                     VALUES($1,'services.management_scope','personal')",
        )
        .bind(account)
        .execute(&mut *reads)
        .await?;
        let defs = native::catalogue(&mut reads, &ctx).await?;
        for name in ["services_list", "service_connection_list"] {
            let binding = &defs
                .iter()
                .find(|def| def.name == name)
                .expect("Chat discovery")
                .binding;
            let mut list = call.clone();
            list.tool_name = name.into();
            let Outcome::Completed(value) =
                native::invoke(&mut reads, &ctx, binding, &list).await?
            else {
                panic!("expected {name}")
            };
            native::verify_receipt(&mut reads, &ctx, binding, &list, &value).await?;
            let text = value.as_str().unwrap();
            if name == "services_list" {
                assert!(text.contains("contact_get") && text.contains("service_connection_list"));
                assert!(!text.contains("contact_create") && !text.contains("service_get"));
            } else {
                assert!(text.contains("contact") && !text.contains("services.management_scope"));
                let mut other = list.clone();
                other.arguments.insert("agent_id".into(), json!(i32::MAX));
                assert!(matches!(
                    native::invoke(&mut reads, &ctx, binding, &other).await?,
                    Outcome::Rejected(_)
                ));
                sqlx::query(
                    "UPDATE public.connection_params SET param_value='all'
                          WHERE connection_id=$1 AND param_name='services.management_scope'",
                )
                .bind(account)
                .execute(&mut *reads)
                .await?;
                assert!(
                    native::verify_receipt(&mut reads, &ctx, binding, &list, &value)
                        .await
                        .is_err()
                );
            }
        }
        reads.rollback().await?;
    }
    // Assigned guidance must remain visible for the entire direct round.
    let root = std::env::temp_dir().join(format!("chat-skill-{}", Uuid::new_v4()));
    let package = root.join("round-guidance");
    std::fs::create_dir_all(&package)?;
    std::fs::write(
        package.join("SKILL.md"),
        "---\nname: round-guidance\ndescription: Check the Polaris guide\n---\n# Polaris\nSynthetic instructions\n",
    )?;
    let result=crate::app::skill::runtime::with_fixture(root.clone(),async{
        let skill:i32=sqlx::query_scalar("INSERT INTO public.skills(code,label) VALUES('round-guidance','Round guide') RETURNING id").fetch_one(&mut *probe).await?;
        sqlx::query("INSERT INTO public.agent_skills(agent_id,skill_id,active) VALUES($1,$2,true)").bind(round.agent_id).bind(skill).execute(&mut *probe).await?;
        let definitions=native::catalogue_with_approval(&mut probe,&ctx).await?;
        let guide=definitions.iter().find(|d|d.name=="skill_round_guidance_read_file").expect("assigned direct guide");
        assert!(guide.description.contains("Check the Polaris guide"));
        let mut read=call.clone();
        read.tool_name=guide.name.clone();
        read.arguments=serde_json::from_value(json!({"path":"SKILL.md"}))?;
        let Outcome::Completed(content)=native::invoke(&mut probe,&ctx,&guide.binding,&read).await? else{panic!("guide unavailable")};
        assert!(content.as_str().unwrap().contains("Synthetic instructions"));
        let sensitive=native::sensitive_context(&definitions);
        assert!(!sensitive.is_empty());
        native::verify_sensitive_context(&mut probe,&ctx,&sensitive).await?;
        let mut packages = vec![];
        for (name,args,expected) in [
            ("skills_list",json!({}),"round-guidance"),
            ("skill_read",json!({"skill_id":skill}),"Synthetic instructions"),
        ] {
            let tool=definitions.iter().find(|d| d.name==name).expect(name);
            let mut query=call.clone();
            query.tool_name=name.into();
            query.arguments=serde_json::from_value(args)?;
            let Outcome::Completed(value)=native::invoke(&mut probe,&ctx,&tool.binding,&query).await? else{panic!("missing {name}")};
            assert!(value.as_str().unwrap().contains(expected));
            native::verify_receipt(&mut probe,&ctx,&tool.binding,&query,&value).await?;
            let mut administrative=query.clone();
            administrative.arguments.insert("administration".into(),json!(true));
            assert!(!matches!(native::invoke(&mut probe,&ctx,&tool.binding,&administrative).await,Ok(Outcome::Completed(_))));
            packages.push((&tool.binding,query,value));
        }
        sqlx::query("UPDATE public.agent_skills SET active=false WHERE skill_id=$1").bind(skill).execute(&mut *probe).await?;
        for (binding,query,value) in packages {
            assert!(native::verify_receipt(&mut probe,&ctx,binding,&query,&value).await.is_err());
        }
        assert!(native::verify_sensitive_context(&mut probe,&ctx,&sensitive).await.is_err());
        assert!(native::verify_receipt(&mut probe,&ctx,&guide.binding,&read,&content).await.is_err());
        Ok::<(),Box<dyn std::error::Error>>(())
    }).await;
    std::fs::remove_dir_all(root)?;
    result?;
    {
        let mut reads = probe.begin().await?;
        let role: i32 =
            sqlx::query_scalar("INSERT INTO public.roles(code) VALUES($1) RETURNING id")
                .bind(format!("tasks-{}", Uuid::new_v4()))
                .fetch_one(&mut *reads)
                .await?;
        sqlx::query(
            "INSERT INTO public.role_privileges(role_id,privilege_id)
            SELECT $1,id FROM public.privileges WHERE code IN ('PROJECT_ACCESS','PROJECT_EDIT','PERMISSION_DECIDE','CHAT_SEND','DOCUMENT_ACCESS')",
        )
        .bind(role)
        .execute(&mut *reads)
        .await?;
        sqlx::query(
            "INSERT INTO public.assignments(user_id,role_id,is_default) VALUES($1,$2,true)",
        )
        .bind(requester)
        .bind(role)
        .execute(&mut *reads)
        .await?;
        sqlx::query(
            "INSERT INTO public.services(code,label,description,connection_schema)
            VALUES('project','Project','','{}') ON CONFLICT(code) DO NOTHING",
        )
        .execute(&mut *reads)
        .await?;
        let account: i32 = sqlx::query_scalar(
            "INSERT INTO public.connections(service_id,agent_id,active)
            SELECT id,$1,true FROM public.services WHERE code='project' RETURNING id",
        )
        .bind(round.agent_id)
        .fetch_one(&mut *reads)
        .await?;
        // Enabled mutations belong to a Project conversation, not ordinary Chat.
        // Old connection settings must not bring retired operations back.
        sqlx::query(
            "INSERT INTO connection_function_state(connection_id,function_name,enabled,state)
             SELECT $1,name,true,'enabled' FROM unnest(ARRAY[
                'project_create','project_topic','project_untopic','project_work'
             ]) AS name",
        ).bind(account).execute(&mut *reads).await?;
        let defs = native::catalogue(&mut reads, &ctx).await?;
        let mut projects: Vec<_> = defs
            .iter()
            .filter(|d| d.name.starts_with("project_"))
            .map(|d| d.name.as_str())
            .collect();
        projects.sort_unstable();
        assert_eq!(
            projects,
            [
                "project_catalog",
                "project_get",
                "project_list",
                "project_preview"
            ]
        );
        let list = defs.iter().find(|d| d.name == "project_list").unwrap();
        let sensitive = native::sensitive_context(&defs);
        native::verify_sensitive_context(&mut reads, &ctx, &sensitive).await?;
        let mut tasks = call.clone();
        tasks.tool_name = "project_list".into();
        let Outcome::Completed(value) =
            native::invoke(&mut reads, &ctx, &list.binding, &tasks).await?
        else {
            panic!("project list")
        };
        native::verify_receipt(&mut reads, &ctx, &list.binding, &tasks, &value).await?;
        sqlx::query(
            "UPDATE messenger_messages SET metadata=jsonb_build_object('chat_context_service','project')
             WHERE id IN (SELECT message_id FROM conversation_round_messages WHERE round_id=$1 AND role='input')",
        ).bind(round.round_id).execute(&mut *reads).await?;
        let contextual = native::catalogue(&mut reads, &ctx).await?;
        for tool in crate::app::services::native_capabilities::PROJECT {
            assert!(
                contextual.iter().any(|entry| entry.name == tool.name),
                "Missing {}",
                tool.name
            );
        }
        let create = contextual
            .iter()
            .find(|d| d.name == "project_create")
            .unwrap();
        assert!(!contextual.iter().any(|d| matches!(
            d.name.as_str(),
            "project_topic" | "project_untopic" | "project_work"
        )));
        let project: i32 = sqlx::query_scalar(
            "WITH config AS (INSERT INTO share_configs(id,resource_kind,global_access)
             VALUES(gen_random_uuid(),'project',2) RETURNING id)
             INSERT INTO projects(label,owner_user_id,created_by,share_id)
             SELECT 'Synthetic project',$1,$1,id FROM config RETURNING id",
        )
        .bind(requester)
        .fetch_one(&mut *reads)
        .await?;
        let mut change = call.clone();
        change.operation_id = Uuid::new_v4();
        change.tool_name = create.name.clone();
        change.policy = create.policy;
        change.arguments = json!({"project_id":project,"title":"Synthetic task"})
            .as_object()
            .unwrap()
            .clone();
        let Outcome::Completed(created) =
            native::invoke(&mut reads, &ctx, &create.binding, &change).await?
        else {
            panic!("Contextual task creation failed")
        };
        assert!(created["id"].is_number());
        native::verify_receipt(&mut reads, &ctx, &create.binding, &change, &created).await?;
        use crate::app::messenger::{interaction_answer, native_input};
        use crate::app::services::authorization_read::notifications;
        sqlx::query("UPDATE messenger_room_users SET role='owner' WHERE room_id=$1")
            .bind(room)
            .execute(&mut *reads)
            .await?;
        sqlx::query(
            "WITH identity AS (
            INSERT INTO messenger_users(id,service_id,external_id,agent_id,is_ai,display_name)
            VALUES(gen_random_uuid(),$1,'agent:'||$2::integer::text,$2,true,'Example') RETURNING id)
            INSERT INTO messenger_room_users(room_id,user_id) SELECT $3,id FROM identity",
        )
        .bind(service)
        .bind(round.agent_id)
        .bind(room)
        .execute(&mut *reads)
        .await?;
        let target = native_input::text_target(&mut reads, room, requester)
            .await?
            .unwrap();
        use crate::app::conversation::mcp_port::native::conversation_approval as decision;
        use crate::core::user::{Actor, Profile};
        let actor = Actor {
            user: Profile {
                id: requester,
                email: "example@example.invalid".into(),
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
        let edit = contextual
            .iter()
            .find(|d| d.name == "project_edit")
            .unwrap();
        assert!(decision::required(&ctx, &edit.binding));
        let id = created["id"].as_i64().unwrap() as i32;
        let get = contextual.iter().find(|d| d.name == "project_get").unwrap();
        let mut lookup = call.clone();
        lookup.tool_name = get.name.clone();
        lookup.arguments = serde_json::from_value(json!({"id":id}))?;
        let Outcome::Completed(before) =
            native::invoke(&mut reads, &ctx, &get.binding, &lookup).await?
        else {
            panic!("Task read failed")
        };
        let version = before["lock_version"].as_i64().unwrap();
        change.tool_name = edit.name.clone();
        change.policy = edit.policy;
        change.arguments = serde_json::from_value(json!({"id":id,"expected_lock_version":version,
            "fields":{"description":"<p>Approved change</p>"}}))?;
        for option in ["deny", "deny_always", "allow_always", "allow"] {
            let allow = option.starts_with("allow");
            let remember = option.ends_with("_always");
            if remember {
                sqlx::query("SAVEPOINT remembered_choice").execute(&mut *reads).await?;
            }
            change.operation_id = Uuid::new_v4();
            assert!(
                native::invoke(&mut reads, &ctx, &edit.binding, &change)
                    .await
                    .is_err()
            );
            decision::request(&mut reads, &ctx, &encryption, &edit.binding, &change).await?;
            assert!(
                decision::execute(&mut reads, &ctx, &encryption, &edit.binding, &change)
                    .await
                    .is_err()
            );
            notifications::deliver_in_test(&mut reads, &encryption, change.operation_id).await?;
            let interaction: Uuid = sqlx::query_scalar(
                "SELECT i.id FROM messenger_interactions i
                JOIN service_action_authorizations a ON a.interaction_id=i.id
                WHERE a.id=$1 AND i.room_id=$2 AND i.kind='tool_action_authorization'",
            )
            .bind(change.operation_id)
            .bind(room.to_string())
            .fetch_one(&mut *reads)
            .await?;
            Box::pin(interaction_answer::capture(
                &mut reads,
                Some(&encryption),
                &actor,
                &target,
                interaction,
                option,
                Some("en"),
            ))
            .await
            .map_err(|e| format!("Chat decision failed: {}", e.status()))?;
            let mut altered = change.clone();
            altered
                .arguments
                .insert("fields".into(), json!({"description":"Different request"}));
            assert!(
                decision::execute(&mut reads, &ctx, &encryption, &edit.binding, &altered)
                    .await
                    .is_err()
            );
            let outcome =
                decision::execute(&mut reads, &ctx, &encryption, &edit.binding, &change).await?;
            let result = match outcome {
                Outcome::Completed(value) if allow => value,
                Outcome::Rejected(value) if !allow => value,
                _ => panic!("Unexpected decision outcome"),
            };
            native::verify_receipt_with_key(
                &mut reads,
                &ctx,
                &edit.binding,
                &change,
                &result,
                Some(&encryption),
            )
            .await?;
            let saved:bool=sqlx::query_scalar("SELECT coalesce(description,'') LIKE '%Approved change%' FROM project_tasks WHERE id=$1")
                .bind(id).fetch_one(&mut *reads).await?;
            assert_eq!(saved, allow);
            let next = native::catalogue(&mut reads, &ctx).await?;
            let offered = next.iter().find(|entry| entry.name == edit.name);
            assert_eq!(offered.is_some(), !remember || allow);
            if let Some(entry) = offered {
                assert_eq!(decision::required(&ctx, &entry.binding), !remember);
            }
            assert!(next.iter().any(|entry| entry.name == "project_transition"
                && decision::required(&ctx, &entry.binding)));
            native::verify_receipt(&mut reads, &ctx, &get.binding, &lookup, &before).await?;
            if allow {
                assert!(
                    decision::execute(&mut reads, &ctx, &encryption, &edit.binding, &change)
                        .await
                        .is_err()
                );
            }
            if remember {
                sqlx::query("ROLLBACK TO SAVEPOINT remembered_choice").execute(&mut *reads).await?;
            }
        }
        sqlx::query(
            "INSERT INTO connection_function_state(connection_id,function_name,enabled,state)
            VALUES($1,'project_edit',false,'disabled')",
        )
        .bind(account)
        .execute(&mut *reads)
        .await?;
        assert!(
            !native::catalogue(&mut reads, &ctx)
                .await?
                .iter()
                .any(|d| d.name == "project_edit")
        );
        sqlx::query(
            "UPDATE messenger_messages SET metadata=jsonb_build_object('chat_context_service','document')
             WHERE id IN (SELECT message_id FROM conversation_round_messages WHERE round_id=$1 AND role='input')",
        ).bind(round.round_id).execute(&mut *reads).await?;
        let documents: i32 = sqlx::query_scalar(
            "INSERT INTO connections(agent_id,service_id,active)
            SELECT $1,id,true FROM services WHERE code='document' RETURNING id",
        )
        .bind(round.agent_id)
        .fetch_one(&mut *reads)
        .await?;
        sqlx::query(
            "INSERT INTO connection_params(connection_id,param_name,param_value)
            VALUES($1,'services.management_scope','personal')",
        )
        .bind(documents)
        .execute(&mut *reads)
        .await?;
        sqlx::query(
            "INSERT INTO connection_function_state(connection_id,function_name,enabled,state)
            VALUES($1,'document_revision_list',true,'ask')",
        )
        .bind(documents)
        .execute(&mut *reads)
        .await?;
        let document_tools = native::catalogue(&mut reads, &ctx).await?;
        let revisions = document_tools
            .iter()
            .find(|entry| entry.name == "document_revision_list")
            .unwrap();
        assert!(decision::required(&ctx, &revisions.binding));
        let mut read_revisions = call.clone();
        read_revisions.operation_id = Uuid::new_v4();
        read_revisions.tool_name = revisions.name.clone();
        read_revisions.arguments =
            serde_json::from_value(json!({"document_id":format!("document://{}",Uuid::new_v4())}))?;
        decision::request(
            &mut reads,
            &ctx,
            &encryption,
            &revisions.binding,
            &read_revisions,
        )
        .await?;
        notifications::deliver_in_test(&mut reads, &encryption, read_revisions.operation_id)
            .await?;
        change.tool_name = create.name.clone();
        change.policy = create.policy;
        change.operation_id = Uuid::new_v4();
        change.arguments =
            serde_json::from_value(json!({"project_id":project,"title":"Other task"}))?;
        assert!(
            native::invoke(&mut reads, &ctx, &create.binding, &change)
                .await
                .is_err()
        );
        sqlx::query("UPDATE public.connections SET active=false WHERE id=$1")
            .bind(account)
            .execute(&mut *reads)
            .await?;
        assert!(
            native::verify_sensitive_context(&mut reads, &ctx, &sensitive)
                .await
                .is_err()
        );
        assert!(
            native::verify_receipt(&mut reads, &ctx, &list.binding, &tasks, &value)
                .await
                .is_err()
        );
        reads.rollback().await?;
    }
    for (name, policy) in [
        ("contact_create", EffectPolicy::NonIdempotent),
        ("contact_list", EffectPolicy::Read),
        ("agent_get", EffectPolicy::Read),
        ("work_update", EffectPolicy::Idempotent),
    ] {
        let mut forged = call.clone();
        forged.tool_name = name.into();
        forged.policy = policy;
        assert!(
            native::invoke_with_approval(&mut probe, &ctx, permit, &forged, &encryption)
                .await
                .is_err()
        );
    }
    // A caller cannot turn a matching tool name into an unobserved command,
    // or act on a revision that changed while the model was responding.
    {
        let mut controls = probe.begin().await?;
        let role: i32 =
            sqlx::query_scalar("INSERT INTO public.roles(code) VALUES($1) RETURNING id")
                .bind(format!("control-{}", Uuid::new_v4()))
                .fetch_one(&mut *controls)
                .await?;
        sqlx::query("INSERT INTO public.role_privileges(role_id,privilege_id) SELECT $1,id FROM public.privileges WHERE code='WORK_EDIT'")
            .bind(role).execute(&mut *controls).await?;
        sqlx::query(
            "INSERT INTO public.assignments(user_id,role_id,is_default) VALUES($1,$2,true)",
        )
        .bind(requester)
        .bind(role)
        .execute(&mut *controls)
        .await?;
        let defs = native::catalogue(&mut controls, &ctx).await?;
        let binding = |name: &str| {
            &defs
                .iter()
                .find(|def| def.name == name)
                .expect("live Work capability")
                .binding
        };
        let item = Uuid::new_v4();
        sqlx::query("INSERT INTO public.work(id,agent_id,requester_user_id,label,ai,status,revision,cost,data,lease_owner)
            VALUES($1,$2,$3,'Synthetic control',false,'CREATE',1,0,'{}','rust-task-text')")
            .bind(item).bind(round.agent_id).bind(requester).execute(&mut *controls).await?;
        let action = |name: &str, policy| EffectCall {
            tool_name: name.into(),
            policy,
            tool_call_id: name.into(),
            turn_id: Uuid::new_v4(),
            operation_id: Uuid::new_v4(),
            arguments: json!({"work_id":format!("galaris://work/{item}")})
                .as_object()
                .unwrap()
                .clone(),
        };
        let pause = action("work_pause", EffectPolicy::NonIdempotent);
        let control = binding("work_pause");
        assert!(matches!(
            native::invoke_conversation_control(&mut controls, &ctx, control, &pause, &[]).await?,
            Outcome::Rejected(_)
        ));
        let query = action("work_get", EffectPolicy::Read);
        let read = binding("work_get");
        let Outcome::Completed(content) = native::invoke(&mut controls, &ctx, read, &query).await?
        else {
            panic!("missing observation")
        };
        let receipt = native::ToolReceipt {
            catalogue_change: None,
            observed_references: None, memory_query: None,
            attachment: None,
            call: query,
            content,
            binding: read.clone(),
            rejected: false,
            approval: None,
        };
        let mut stale = controls.begin().await?;
        sqlx::query("UPDATE public.work SET revision=2 WHERE id=$1")
            .bind(item)
            .execute(&mut *stale)
            .await?;
        assert!(matches!(
            native::invoke_conversation_control(
                &mut stale,
                &ctx,
                control,
                &pause,
                std::slice::from_ref(&receipt)
            )
            .await?,
            Outcome::Rejected(_)
        ));
        stale.rollback().await?;
        let Outcome::Completed(held) =
            native::invoke_conversation_control(&mut controls, &ctx, control, &pause, &[receipt])
                .await?
        else {
            panic!("missing pause")
        };
        native::verify_conversation_control(&mut controls, &ctx, control, &pause, &held).await?;
        // A Chat control needs a fresh read at dispatch. Its sealed receipt
        // must survive the scheduler advancing before the model replies.
        let resume = action("work_resume", EffectPolicy::NonIdempotent);
        let release = binding("work_resume");
        let read_again = action("work_get", EffectPolicy::Read);
        let Outcome::Completed(content) =
            native::invoke(&mut controls, &ctx, read, &read_again).await?
        else { panic!("missing paused Work") };
        let observed = native::ToolReceipt {
            catalogue_change: None,
            observed_references: None, memory_query: None, attachment: None, call: read_again, content,
            binding: read.clone(), rejected: false, approval: None,
        };
        let Outcome::Completed(resumed) = native::invoke_conversation_control(
            &mut controls, &ctx, release, &resume, std::slice::from_ref(&observed),
        ).await? else { panic!("missing resume receipt") };
        let snapshot: serde_json::Value = serde_json::from_str(resumed.as_str().unwrap())?;
        assert_eq!(snapshot["action"], "resumed");
        assert_eq!(snapshot["paused"], false);
        assert!(matches!(native::invoke_conversation_control(
            &mut controls, &ctx, release, &resume, &[observed],
        ).await?, Outcome::Rejected(_)));
        sqlx::query("UPDATE public.work SET status='DISPATCH', revision=revision+1 WHERE id=$1")
            .bind(item).execute(&mut *controls).await?;
        native::verify_conversation_control(&mut controls, &ctx, release, &resume, &resumed)
            .await.expect("a scheduler transition must not erase the accepted resume");
        native::verify_conversation_control(&mut controls, &ctx, control, &pause, &held).await?;
        let mut wrong_target = resume.clone();
        wrong_target.arguments.insert("work_id".into(), json!(format!("galaris://work/{}",Uuid::new_v4())));
        assert!(native::verify_conversation_control(
            &mut controls, &ctx, release, &wrong_target, &resumed,
        ).await.is_err());
        sqlx::query("DELETE FROM public.role_privileges WHERE role_id=$1")
            .bind(role)
            .execute(&mut *controls)
            .await?;
        assert!(
            native::verify_conversation_control(&mut controls, &ctx, control, &pause, &held)
                .await
                .is_err()
        );
        assert!(native::verify_conversation_control(
            &mut controls, &ctx, release, &resume, &resumed,
        ).await.is_err());
        controls.rollback().await?;
    }
    let wrong = Context::Conversation {
        terminal_at: None,
        claim: round.clone(),
        requester: requester + 1,
    };
    assert!(
        native::verify_receipt(&mut probe, &wrong, permit, &call, &value)
            .await
            .is_err()
    );
    let mut changed = probe.begin().await?;
    sqlx::query("INSERT INTO public.connection_function_state(connection_id,function_name,enabled,state) VALUES($1,'team_list',true,'ask')")
        .bind(account.unwrap()).execute(&mut *changed).await?;
    assert!(
        native::catalogue_with_approval(&mut changed, &ctx)
            .await?
            .iter()
            .any(|d| d.name == "team_list" && native::conversation_approval::required(&ctx, &d.binding))
    );
    assert!(
        native::invoke_with_approval(&mut changed, &ctx, permit, &call, &encryption)
            .await
            .is_err()
    );
    assert!(
        native::verify_receipt(&mut changed, &ctx, permit, &call, &value)
            .await
            .is_err()
    );
    changed.rollback().await?;
    sqlx::query("WITH outsider AS(
        INSERT INTO public.messenger_users(id,service_id,external_id) VALUES(gen_random_uuid(),$1,$2) RETURNING id
    ) INSERT INTO public.messenger_room_users(room_id,user_id) SELECT $3,id FROM outsider")
        .bind(service).bind(format!("guest:{}",Uuid::new_v4())).bind(room).execute(&mut *probe).await?;
    assert!(
        native::verify_receipt(&mut probe, &ctx, permit, &call, &value)
            .await
            .is_err()
    );
    assert!(
        native::invoke_with_approval(&mut probe, &ctx, permit, &call, &encryption)
            .await
            .is_err()
    );
    assert!(
        !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM public.service_action_authorizations WHERE agent_id=$1)"
        )
        .bind(round.agent_id)
        .fetch_one(&mut *probe)
        .await?
    );
    probe.rollback().await?;
    Ok(())
}
