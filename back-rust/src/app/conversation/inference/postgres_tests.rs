use super::{
    DeepClaim, DeepDriver, RoundClaim, authorize_deep, authorize_native_round_subscription,
    authorize_round,
};
use crate::{
    app::{
        agent::contracts::{InferenceError, InferenceRequest, ModelParameters, Output},
        conversation::execution::{NATIVE_TEXT_WORKER, OriginClaim},
        llm::{
            embedded_limit::{LimitError, enforce},
            store::InferenceAuthority,
        },
        task::inference::{TaskClaim, TaskDriver, TaskStep, authorize_task, authorize_task_step},
    },
    core::{database, settings::Settings},
};
use serde_json::json;
use uuid::Uuid;

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_agent_origin_permissions_and_leases() -> Result<(), Box<dyn std::error::Error>> {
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

    let task_lease = Uuid::new_v4();
    let task = TaskClaim {
        task_id: Uuid::new_v4(),
        attempt_id: Uuid::new_v4(),
        run_id: Uuid::new_v4(),
        agent_id,
        model_id,
        model_code,
        reasoning_effort: None,
        executor_profile_effort: Some("standard".into()),
        request_limit: Some(5),
        driver: TaskDriver::ClaudeEmbedded,
    };
    let task_binding = json!({
        "request_run_id": task.run_id, "driver_code": "claude_embedded", "model_id": model_id,
        "model_code": task.model_code, "reasoning_effort": null, "executor_profile_effort": "standard",
        "request_limit": 5,
    });
    sqlx::query(
        "INSERT INTO public.tasks
             (id, label, ai, cost, agent_id, requester_user_id, status, lease_token, lease_expires_at, data)
         VALUES ($1, 'Synthetic goal', true, 0, $2, $3, 'EXEC', $4,
                 clock_timestamp() + interval '10 minutes', $5)",
    ).bind(task.task_id).bind(agent_id).bind(requester).bind(task_lease)
        .bind(json!({"_agent_run_identity": task_binding})).execute(&mut *transaction).await?;
    sqlx::query(
        "INSERT INTO public.task_attempts (id, task_id, attempt_number, phase, status, worker_id, lease_token, data)
         VALUES ($1, $2, 1, 'EXEC', 'CLAIMED', 'synthetic', $3, $4)",
    ).bind(task.attempt_id).bind(task.task_id).bind(task_lease)
        .bind(json!({"agent_run": task_binding})).execute(&mut *transaction).await?;
    let authority = authorize_task(&mut transaction, &task).await?;
    assert_eq!(authority.requester_user_id, Some(requester));
    assert_eq!(authority.lease_token, task_lease);
    assert_eq!(authority.request_limit, task.request_limit);
    assert_eq!(
        authority.correlation_ref,
        format!("task:{}:attempt:{}", task.task_id, task.attempt_id)
    );
    sqlx::query("UPDATE public.tasks SET lease_expires_at = clock_timestamp() WHERE id = $1")
        .bind(task.task_id)
        .execute(&mut *transaction)
        .await?;
    assert!(matches!(
        authorize_task(&mut transaction, &task).await,
        Err(InferenceError::Forbidden)
    ));

    let dispatch = TaskClaim {
        task_id: Uuid::new_v4(),
        attempt_id: Uuid::new_v4(),
        run_id: Uuid::new_v4(),
        executor_profile_effort: None,
        request_limit: Some(3),
        driver: TaskDriver::Internal,
        ..task.clone()
    };
    let dispatch_lease = Uuid::new_v4();
    let dispatch_binding = json!({
        "task_step": "dispatch", "task_id": dispatch.task_id, "attempt_id": dispatch.attempt_id,
        "request_run_id": dispatch.run_id, "driver_code": "internal", "model_id": dispatch.model_id,
        "model_code": dispatch.model_code, "reasoning_effort": null, "executor_profile_effort": null,
        "request_limit": 3,
    });
    sqlx::query(
        "INSERT INTO public.tasks
             (id,label,ai,cost,agent_id,requester_user_id,status,lease_owner,lease_token,lease_expires_at,data)
         VALUES ($1,'Synthetic route',false,0,$2,$3,'CREATE','rust-task-text',$4,
                 clock_timestamp()+interval '10 minutes',$5)",
    ).bind(dispatch.task_id).bind(agent_id).bind(requester).bind(dispatch_lease)
        .bind(json!({"_agent_run_identity": dispatch_binding})).execute(&mut *transaction).await?;
    sqlx::query(
        "INSERT INTO public.task_attempts (id,task_id,attempt_number,phase,status,worker_id,lease_token,data)
         VALUES ($1,$2,1,'CREATE','CLAIMED','rust-task-text',$3,$4)",
    ).bind(dispatch.attempt_id).bind(dispatch.task_id).bind(dispatch_lease)
        .bind(json!({"agent_run": dispatch_binding})).execute(&mut *transaction).await?;
    let authority = authorize_task_step(&mut transaction, &dispatch, TaskStep::Dispatch).await?;
    assert_eq!(authority.lease_token, dispatch_lease);
    assert_eq!(authority.request_limit, Some(3));
    assert!(matches!(
        authorize_task(&mut transaction, &dispatch).await,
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
        "UPDATE public.task_attempts SET worker_id = 'synthetic-python-scheduler' WHERE id = $1",
    )
    .bind(dispatch.attempt_id)
    .execute(&mut *transaction)
    .await?;
    assert!(matches!(
        authorize_task_step(&mut transaction, &dispatch, TaskStep::Dispatch).await,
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
        authorize_native_round_subscription(&mut transaction, &round)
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
        authorize_native_round_subscription(&mut transaction, &round)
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
    let proof = authorize_native_round_subscription(&mut transaction, &round)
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

    sqlx::query("UPDATE public.messenger_messages SET created_by = $2 WHERE id = $1")
        .bind(message)
        .bind(another_manager)
        .execute(&mut *transaction)
        .await?;
    assert!(authorize_round(&mut transaction, &round).await.is_ok());
    assert!(
        authorize_native_round_subscription(&mut transaction, &round)
            .await?
            .is_none()
    );
    assert!(matches!(
        proof.recheck(&mut transaction).await,
        Err(InferenceError::SubscriptionDenied)
    ));
    sqlx::query("UPDATE public.messenger_messages SET created_by = $2 WHERE id = $1")
        .bind(message)
        .bind(requester)
        .execute(&mut *transaction)
        .await?;
    sqlx::query("UPDATE public.assignments SET deleted_at = clock_timestamp() WHERE user_id = $1 AND role_id = $2")
        .bind(requester).bind(role).execute(&mut *transaction).await?;
    assert!(
        authorize_native_round_subscription(&mut transaction, &round)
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
        authorize_native_round_subscription(&mut transaction, &round).await,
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
