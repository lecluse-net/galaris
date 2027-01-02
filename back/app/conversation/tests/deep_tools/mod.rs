use super::*;
use crate::{
    app::conversation::execution_port::claude::ToolExchange,
    core::{database, settings::Settings},
};
use sqlx::Acquire;

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_deep_directory_binds_receipts_per_tool_and_shares_budget()
-> Result<(), Box<dyn std::error::Error>> {
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let mut db = pool.begin().await?;
    let fixture = Uuid::new_v4().simple().to_string();
    let (agent_id, manager): (i32, i32) = sqlx::query_as(
        "WITH owner AS (
           INSERT INTO public.users (email, hashed_password, is_active)
           VALUES ($1, 'synthetic', true) RETURNING id
         ), title AS (
           INSERT INTO public.titles (label, gender) VALUES ('Fixture', 'N') RETURNING id
         )
         INSERT INTO public.agents (code, user_id, title_id, first_name, last_name)
         SELECT $2, owner.id, title.id, 'Fixture', 'Reader' FROM owner CROSS JOIN title
         RETURNING id, user_id",
    )
    .bind(format!("directory-{fixture}@example.invalid"))
    .bind(format!("directory-{fixture}"))
    .fetch_one(&mut *db)
    .await?;
    let requester: i32 = sqlx::query_scalar(
        "INSERT INTO public.users (email, hashed_password, is_active)
         VALUES ($1,'synthetic',true) RETURNING id",
    )
    .bind(format!("directory-requester-{fixture}@example.invalid"))
    .fetch_one(&mut *db)
    .await?;
    let role: i32 = sqlx::query_scalar("INSERT INTO public.roles (code) VALUES ($1) RETURNING id")
        .bind(format!("directory-{fixture}"))
        .fetch_one(&mut *db)
        .await?;
    let grants = sqlx::query(
        "INSERT INTO public.role_privileges (role_id, privilege_id)
         SELECT $1,id FROM public.privileges WHERE code='AGENT_MANAGE_ALL'",
    )
    .bind(role)
    .execute(&mut *db)
    .await?;
    assert_eq!(grants.rows_affected(), 1);
    sqlx::query(
        "INSERT INTO public.assignments (user_id, role_id, is_default) VALUES ($1,$2,true)",
    )
    .bind(requester)
    .bind(role)
    .execute(&mut *db)
    .await?;
    sqlx::query(
        "INSERT INTO public.services (code, label, description, connection_schema)
         VALUES ('chat', 'Chat', '', '{}'), ('agent', 'Agent', '', '{}') ON CONFLICT (code) DO NOTHING",
    ).execute(&mut *db).await?;
    let (chat, chat_service): (i32, i32) = sqlx::query_as(
        "INSERT INTO public.connections (service_id, agent_id, active)
         SELECT id, $1, true FROM public.services WHERE code = 'chat' RETURNING id, service_id",
    )
    .bind(agent_id)
    .fetch_one(&mut *db)
    .await?;
    let (directory, directory_service): (i32, i32) = sqlx::query_as(
        "INSERT INTO public.connections (service_id, agent_id, active)
         SELECT id, $1, true FROM public.services WHERE code = 'agent' RETURNING id, service_id",
    )
    .bind(agent_id)
    .fetch_one(&mut *db)
    .await?;
    sqlx::query(
        "INSERT INTO public.connection_function_state (connection_id, function_name, enabled, state)
         VALUES ($1,'team_list',true,'enabled'), ($1,'team_members',true,'enabled')",
    )
    .bind(directory)
    .execute(&mut *db)
    .await?;
    let room = Uuid::new_v4();
    let party = Uuid::new_v4();
    let message = Uuid::new_v4();
    let external = format!("user:{requester}");
    sqlx::query(
        "INSERT INTO public.messenger_rooms (id, connection_id, external_id, label, kind, conversation_type)
         VALUES ($1, $2, $3, 'Synthetic room', 'direct', 'text')",
    ).bind(room).bind(chat).bind(&fixture).execute(&mut *db).await?;
    sqlx::query(
        "INSERT INTO public.messenger_users (id, service_id, external_id, galaris_user_id)
         VALUES ($1, $2, $3, $4)",
    )
    .bind(party)
    .bind(chat_service)
    .bind(&external)
    .bind(requester)
    .execute(&mut *db)
    .await?;
    sqlx::query("INSERT INTO public.messenger_room_users (room_id, user_id) VALUES ($1, $2)")
        .bind(room)
        .bind(party)
        .execute(&mut *db)
        .await?;
    sqlx::query(
        "INSERT INTO public.messenger_messages
            (id, messenger_room_id, connection_id, service_id, remote_message_id, direction, platform,
             user_id, requester_user_id, messenger_user_id, text)
         VALUES ($1, $2, $3, $4, $5, 'inbound', 'internal', $6, $7, $8, 'Synthetic message')",
    ).bind(message).bind(room).bind(chat).bind(chat_service).bind(&fixture)
        .bind(external).bind(requester).bind(party).execute(&mut *db).await?;
    let claim = DeepClaim {
        session_id: Uuid::new_v4(),
        submission_id: Uuid::new_v4(),
        lease_token: Uuid::new_v4(),
        agent_id,
        model_id: 17,
        model_code: "synthetic-model".into(),
        request_limit: Some(5),
        reasoning_effort: None,
        driver: DeepDriver::ClaudeEmbedded,
    };
    sqlx::query(
        "INSERT INTO public.deep_sessions (id, room_id, agent_id, requester_user_id, driver_code, target)
         VALUES ($1, $2, $3, $4, 'claude_embedded', $5)",
    ).bind(claim.session_id).bind(room).bind(agent_id).bind(requester).bind(json!({
        "provider_code": "claude_embedded", "target_ref": format!("agent:{agent_id}:driver:claude_embedded"),
        "transport": "embedded", "ready": true, "revision": "",
    })).execute(&mut *db).await?;
    sqlx::query(
        "INSERT INTO public.deep_submissions
            (id, session_id, message_id, state, last_sequence, lease_token, lease_until, inference_admission)
         VALUES ($1, $2, $3, 'running', 0, $4, clock_timestamp() + interval '10 minutes', $5)",
    ).bind(claim.submission_id).bind(claim.session_id).bind(message).bind(claim.lease_token).bind(json!({
        "model_id": claim.model_id, "model_code": claim.model_code, "reasoning_effort": null,
        "request_limit": 5, "claim": claim.lease_token, "tool_call_limit": 2, "tool_calls_used": 0,
    })).execute(&mut *db).await?;
    let team_name = format!("Équipe %_{fixture}");
    let team: i32 = sqlx::query_scalar(
        "INSERT INTO public.agent_groups (name, description) VALUES ($1, 'Synthétique') RETURNING id",
    ).bind(&team_name).fetch_one(&mut *db).await?;
    sqlx::query("INSERT INTO public.team_users (team_id, user_id) VALUES ($1, $2)")
        .bind(team)
        .bind(requester)
        .execute(&mut *db)
        .await?;
    sqlx::query("INSERT INTO public.agent_teams (team_id, agent_id) VALUES ($1, $2)")
        .bind(team)
        .bind(agent_id)
        .execute(&mut *db)
        .await?;
    let args = json!({"search": format!("%_{fixture}")})
        .as_object()
        .unwrap()
        .clone();

    let cipher = Arc::new(Encryption::from_master_key(
        Some("synthetic Deep directory master key for tests"),
        false,
    )?);
    // The Python Claude SDK mounts its native MCP tools with the internal
    // runtime policy, independently of the Deep driver selection.
    sqlx::query(
        "INSERT INTO public.harness_execution_configurations (id,provider_code,revision,policy)
         VALUES ($1,'internal',1,'{}') ON CONFLICT (provider_code)
         DO UPDATE SET policy=EXCLUDED.policy, deleted_at=NULL",
    )
    .bind(Uuid::new_v4())
    .execute(&mut *db)
    .await?;
    let binding = DeepTeamDirectory::initial_binding(&mut db, &cipher, &claim)
        .await?
        .unwrap();
    let mut wrong_claim = claim.clone();
    wrong_claim.lease_token = Uuid::new_v4();
    let wrong = DeepTeamDirectory::new(pool.clone(), Arc::clone(&cipher), wrong_claim, binding);
    assert_eq!(
        wrong.execute_in(&mut db, "toolu_a", args.clone()).await,
        Err(InferenceError::Forbidden)
    );
    let tools = DeepTeamDirectory::new(pool.clone(), Arc::clone(&cipher), claim.clone(), binding);
    let admitted = admission(&mut db, &cipher, &claim).await?;
    assert_eq!(admitted.0["tool_calls_used"], 0);
    assert!(admitted.1.is_none());

    sqlx::query(
        "UPDATE public.connection_function_state SET enabled=false,state='disabled'
         WHERE connection_id=$1 AND function_name='team_list'",
    )
    .bind(directory)
    .execute(&mut *db)
    .await?;
    assert_eq!(
        tools.execute_in(&mut db, "toolu_a", args.clone()).await,
        Err(InferenceError::Forbidden)
    );
    assert_eq!(admission(&mut db, &cipher, &claim).await?, admitted);
    sqlx::query(
        "UPDATE public.connection_function_state SET enabled=true,state='enabled'
         WHERE connection_id=$1 AND function_name='team_list'",
    )
    .bind(directory)
    .execute(&mut *db)
    .await?;

    let mut manager_inactive = db.begin().await?;
    sqlx::query("UPDATE public.users SET is_active=false WHERE id=$1")
        .bind(manager)
        .execute(&mut *manager_inactive)
        .await?;
    // The requester still has a live Chat grant independently of the
    // manager. Enabled must also require an active responsible human.
    authorize_deep(&mut manager_inactive, &claim, Some(&cipher)).await?;
    let manager_refusal = tools
        .execute_in(&mut manager_inactive, "toolu_a", args.clone())
        .await
        .err();
    let manager_unchanged = persisted_effect(&mut manager_inactive, &claim).await? == admitted;
    manager_inactive.rollback().await?;

    let mut harness_revoked = db.begin().await?;
    sqlx::query(
        "UPDATE public.harness_execution_configurations SET policy=$1,revision=revision+1
         WHERE provider_code='internal' AND deleted_at IS NULL",
    )
    .bind(json!({"disabled_capabilities":["execute"]}))
    .execute(&mut *harness_revoked)
    .await?;
    authorize_deep(&mut harness_revoked, &claim, Some(&cipher)).await?;
    let harness_refusal = tools
        .execute_in(&mut harness_revoked, "toolu_a", args.clone())
        .await
        .err();
    let harness_unchanged = persisted_effect(&mut harness_revoked, &claim).await? == admitted;
    harness_revoked.rollback().await?;

    assert_eq!(
        [
            (manager_refusal, manager_unchanged),
            (harness_refusal, harness_unchanged)
        ],
        [
            (Some(InferenceError::Forbidden), true),
            (Some(InferenceError::Forbidden), true)
        ],
        "an inactive manager or revoked harness execute capability must prevent an effect and its debit",
    );
    sqlx::query(
        "DELETE FROM public.connection_function_state WHERE connection_id=$1 AND function_name='team_list'",
    )
    .bind(directory)
    .execute(&mut *db)
    .await?;

    sqlx::query(
        "INSERT INTO public.service_function_state (service_id, function_name, enabled, state)
         VALUES ($1, 'team_list', true, 'ask') ON CONFLICT (service_id, capability_kind, function_name)
         DO UPDATE SET enabled = true, state = 'ask'",
    ).bind(directory_service).execute(&mut *db).await?;
    assert_eq!(
        tools.execute_in(&mut db, "toolu_a", args.clone()).await,
        Err(InferenceError::Forbidden)
    );
    sqlx::query(
        "INSERT INTO public.connection_function_state (connection_id, function_name, enabled, state)
         VALUES ($1, 'team_list', true, null)",
    ).bind(directory).execute(&mut *db).await?;

    let DirectoryReadOutcome::Page(first) =
        tools.execute_in(&mut db, "toolu_a", args.clone()).await?
    else {
        panic!("team_list must return a page");
    };
    assert_eq!(
        serde_json::from_str::<Value>(&first)?,
        json!({
            "items": [{"id": team, "agent_id": null, "name": team_name, "description": "Synthétique",
                       "human_count": 1, "agent_count": 1}],
            "count": 1, "offset": 0, "limit": 50, "has_more": false, "next_offset": null,
        })
    );
    let (debit, ciphertext) = admission(&mut db, &cipher, &claim).await?;
    let ciphertext = ciphertext.unwrap();
    assert_eq!(debit["tool_calls_used"], 1);
    assert!(!ciphertext.contains("Synthétique"));
    assert_ne!(
        journal(Some(&ciphertext), &cipher, &claim)?.operation_id(claim.submission_id, "toolu_a"),
        None
    );

    let list_answer: AIResult = serde_json::from_value(json!({
        "prompt":"Synthetic directory request", "result":"Synthetic answer",
        "usage":{"tool_calls":1}, "messages":[
            {"type":"tool","tool_name":"team_list","tool_call_external_id":"toolu_a",
             "tool_arguments":args,"content":first}
        ],
    }))?;
    assert!(validate_terminal_checkpoint(&mut db, &cipher, &claim, &list_answer).await?);
    let mut withdrawn = db.begin().await?;
    sqlx::query("UPDATE public.agent_groups SET deleted_at=clock_timestamp() WHERE id=$1")
        .bind(team)
        .execute(&mut *withdrawn)
        .await?;
    assert_eq!(
        validate_terminal_checkpoint(&mut withdrawn, &cipher, &claim, &list_answer).await,
        Err(InferenceError::Forbidden)
    );
    withdrawn.rollback().await?;

    let members_binding =
        DeepTeamDirectory::initial_binding_for(&mut db, &cipher, &claim, DirectoryRead::Members)
            .await?
            .unwrap();
    let members = DeepTeamDirectory::new_for(
        pool.clone(),
        Arc::clone(&cipher),
        claim.clone(),
        members_binding,
        DirectoryRead::Members,
    );
    let members_args = json!({"team_id":team,"kind":"agent"})
        .as_object()
        .unwrap()
        .clone();
    assert_eq!(
        members
            .execute_in(&mut db, "toolu_a", members_args.clone())
            .await,
        Err(InferenceError::Forbidden)
    );
    sqlx::query(
        "UPDATE public.connection_function_state SET state='ask' WHERE connection_id=$1 AND function_name='team_members'",
    ).bind(directory).execute(&mut *db).await?;
    assert_eq!(
        DeepTeamDirectory::initial_binding_for(&mut db, &cipher, &claim, DirectoryRead::Members)
            .await?,
        None
    );
    assert_eq!(
        members
            .execute_in(&mut db, "toolu_b", members_args.clone())
            .await,
        Err(InferenceError::Forbidden)
    );
    assert_eq!(
        admission(&mut db, &cipher, &claim).await?,
        (debit, Some(ciphertext))
    );
    sqlx::query(
        "UPDATE public.connection_function_state SET state='enabled' WHERE connection_id=$1 AND function_name='team_members'",
    ).bind(directory).execute(&mut *db).await?;

    let DirectoryReadOutcome::Page(member_content) = members
        .execute_in(&mut db, "toolu_b", members_args.clone())
        .await?
    else {
        panic!("the active team must return a members page");
    };
    let page: Value = serde_json::from_str(&member_content)?;
    assert_eq!(page["team"]["id"], team);
    assert_eq!(page["items"].as_array().unwrap().len(), 1);
    assert_eq!(page["items"][0]["agent_id"], agent_id);
    let pair = ToolExchange {
        id: "toolu_b".into(),
        arguments: members_args.clone(),
        content: member_content.clone(),
    };
    assert!(validate_live_member_receipt(&mut db, &cipher, &claim, &pair, false).await?);
    assert!(!validate_live_member_receipt(&mut db, &cipher, &claim, &pair, true).await?);
    let mut forged = pair.clone();
    forged.content.push(' ');
    assert!(!validate_live_member_receipt(&mut db, &cipher, &claim, &forged, false).await?);
    assert_eq!(
        members
            .execute_in(&mut db, "toolu_b", members_args.clone())
            .await?,
        DirectoryReadOutcome::Page(member_content.clone())
    );
    assert_eq!(
        members
            .execute_in(&mut db, "toolu_c", members_args.clone())
            .await,
        Err(InferenceError::BudgetExhausted)
    );
    let (debit, ciphertext) = admission(&mut db, &cipher, &claim).await?;
    let ciphertext = ciphertext.unwrap();
    assert_eq!(debit["tool_calls_used"], 2);

    let mut terminal: AIResult = serde_json::from_value(json!({
        "prompt":"Synthetic directory request", "result":"Synthetic final answer",
        "usage":{"tool_calls":2}, "messages":[
            {"type":"tool","tool_name":"team_list","tool_call_external_id":"toolu_a","tool_arguments":args,"content":first},
            {"type":"tool","tool_name":"team_members","tool_call_external_id":"toolu_b","tool_arguments":members_args,"content":member_content},
        ],
    }))?;
    assert!(validate_terminal_checkpoint(&mut db, &cipher, &claim, &terminal).await?);

    // Both the projected answer and its counter omit the second read. The
    // durable journal still owns the receipt and must prevent publication.
    let mut omitted = db.begin().await?;
    sqlx::query(
        "UPDATE public.deep_submissions
         SET inference_admission=jsonb_set(inference_admission, '{tool_calls_used}', '1'::jsonb)
         WHERE id=$1",
    )
    .bind(claim.submission_id)
    .execute(&mut *omitted)
    .await?;
    let mut partial = terminal.clone();
    partial.messages.pop();
    partial.usage.tool_calls = 1;
    assert_eq!(
        validate_terminal_checkpoint(&mut omitted, &cipher, &claim, &partial).await,
        Err(InferenceError::Forbidden)
    );
    omitted.rollback().await?;

    let mut missing_team = db.begin().await?;
    sqlx::query(
        "UPDATE public.deep_submissions
         SET inference_admission=jsonb_set(inference_admission, '{tool_call_limit}', '3'::jsonb)
         WHERE id=$1",
    )
    .bind(claim.submission_id)
    .execute(&mut *missing_team)
    .await?;
    sqlx::query("UPDATE public.agent_groups SET deleted_at=clock_timestamp() WHERE id=$1")
        .bind(team)
        .execute(&mut *missing_team)
        .await?;
    assert_eq!(
        members
            .execute_in(&mut missing_team, "toolu_missing", members_args.clone())
            .await?,
        DirectoryReadOutcome::TeamNotFound,
    );
    let prior = persisted_effect(&mut missing_team, &claim).await?;
    assert_eq!(prior.0["tool_calls_used"], 3);
    assert!(prior.1.is_some());
    // A replay of this exact operation has a stable error even when the team
    // is restored and a fresh directory read would now find its members.
    sqlx::query("UPDATE public.agent_groups SET deleted_at=NULL WHERE id=$1")
        .bind(team)
        .execute(&mut *missing_team)
        .await?;
    assert_eq!(
        members
            .execute_in(&mut missing_team, "toolu_missing", members_args.clone())
            .await?,
        DirectoryReadOutcome::TeamNotFound,
    );
    assert_eq!(persisted_effect(&mut missing_team, &claim).await?, prior);

    let returned_error = ToolExchange {
        id: "toolu_missing".into(),
        arguments: members_args.clone(),
        content: team_directory::TEAM_NOT_FOUND_MESSAGE.into(),
    };
    assert!(
        validate_live_member_receipt(&mut missing_team, &cipher, &claim, &returned_error, true)
            .await?
    );
    assert!(
        !validate_live_member_receipt(&mut missing_team, &cipher, &claim, &returned_error, false)
            .await?
    );
    let mut forged_error = returned_error.clone();
    forged_error.content.push(' ');
    assert!(
        !validate_live_member_receipt(&mut missing_team, &cipher, &claim, &forged_error, true)
            .await?
    );
    let mut wrong_team = members_args.clone();
    wrong_team.insert("team_id".into(), json!(i64::from(team) + 1));
    assert_eq!(
        members
            .execute_in(&mut missing_team, "toolu_missing", wrong_team)
            .await,
        Err(InferenceError::Forbidden)
    );
    let mut with_error = terminal.clone();
    with_error.usage.tool_calls = 3;
    with_error.messages.push(serde_json::from_value(json!({
        "type":"tool","tool_name":"team_members","tool_call_external_id":returned_error.id,
        "tool_arguments":returned_error.arguments,"content":returned_error.content,"success":false,
    }))?);
    assert!(validate_terminal_checkpoint(&mut missing_team, &cipher, &claim, &with_error).await?);
    with_error.messages[2].success = true;
    assert_eq!(
        validate_terminal_checkpoint(&mut missing_team, &cipher, &claim, &with_error).await,
        Err(InferenceError::Forbidden)
    );
    with_error.messages[2].success = false;
    with_error.messages[2].tool_result = Some(Map::new());
    assert_eq!(
        validate_terminal_checkpoint(&mut missing_team, &cipher, &claim, &with_error).await,
        Err(InferenceError::Forbidden)
    );
    with_error.messages[2].tool_result = None;
    with_error.messages[2].message_type = MessageType::Text;
    assert_eq!(
        validate_terminal_checkpoint(&mut missing_team, &cipher, &claim, &with_error).await,
        Err(InferenceError::Forbidden)
    );
    missing_team.rollback().await?;

    terminal.messages[1].tool_name = Some("team_list".into());
    assert_eq!(
        validate_terminal_checkpoint(&mut db, &cipher, &claim, &terminal).await,
        Err(InferenceError::Forbidden)
    );

    let mut revoked_member = db.begin().await?;
    sqlx::query("DELETE FROM public.agent_teams WHERE team_id=$1 AND agent_id=$2")
        .bind(team)
        .bind(agent_id)
        .execute(&mut *revoked_member)
        .await?;
    assert!(
        !validate_live_member_receipt(&mut revoked_member, &cipher, &claim, &pair, false).await?
    );
    assert_eq!(
        members
            .execute_in(&mut revoked_member, "toolu_b", members_args)
            .await,
        Err(InferenceError::Forbidden)
    );
    revoked_member.rollback().await?;

    sqlx::query("UPDATE public.agent_groups SET deleted_at = clock_timestamp() WHERE id = $1")
        .bind(team)
        .execute(&mut *db)
        .await?;
    let reattached = DeepTeamDirectory::new(pool, Arc::clone(&cipher), claim.clone(), binding);
    assert_eq!(
        reattached
            .execute_in(&mut db, "toolu_a", args.clone())
            .await?,
        DirectoryReadOutcome::Page(first)
    );
    assert_eq!(
        reattached.execute_in(&mut db, "toolu_a", Map::new()).await,
        Err(InferenceError::Forbidden)
    );
    assert_eq!(
        reattached
            .execute_in(&mut db, "toolu_b", args.clone())
            .await,
        Err(InferenceError::Forbidden)
    );
    assert_eq!(
        reattached
            .execute_in(&mut db, "toolu_new_list", args.clone())
            .await,
        Err(InferenceError::BudgetExhausted)
    );

    sqlx::query(
        "UPDATE public.connection_function_state SET state = 'disabled' WHERE connection_id = $1 AND function_name='team_list'",
    )
    .bind(directory)
    .execute(&mut *db)
    .await?;
    assert_eq!(
        reattached.execute_in(&mut db, "toolu_a", args).await,
        Err(InferenceError::Forbidden)
    );
    let (current_admission, current_ciphertext) = admission(&mut db, &cipher, &claim).await?;
    assert_eq!(current_admission, debit);
    assert_eq!(current_ciphertext.as_deref(), Some(ciphertext.as_str()));
    db.rollback().await?;
    Ok(())
}

async fn persisted_effect(
    db: &mut Tx<'_>,
    claim: &DeepClaim,
) -> Result<(Value, Option<String>), sqlx::Error> {
    sqlx::query_as(
        "SELECT inference_admission,encrypted_checkpoint FROM public.deep_submissions WHERE id=$1",
    )
    .bind(claim.submission_id)
    .fetch_one(&mut **db)
    .await
}
