use super::*;
use crate::core::user::{Actor, Profile};

mod inactive;
mod quota;

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_team_list_approval_reuses_the_exact_receipt_and_fences_cancellation()
-> Result<(), Box<dyn std::error::Error>> {
    let settings = crate::core::settings::Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = crate::core::database::pool(&settings.database);
    let encryption =
        Encryption::from_master_key(Some("synthetic team approval fixture key only"), false)?;
    let mut db = pool.begin().await?;
    let unique = Uuid::new_v4().simple().to_string();
    let (agent_id, owner): (i32, i32) = sqlx::query_as(
        "WITH owner AS (
           INSERT INTO public.users (email, hashed_password, is_active)
           VALUES ($1, 'synthetic', true) RETURNING id
         ), title AS (INSERT INTO public.titles (label, gender) VALUES ('Fixture', 'N') RETURNING id)
         INSERT INTO public.agents (code, user_id, title_id, first_name, last_name)
         SELECT $2, owner.id, title.id, 'Fixture', 'Approval' FROM owner CROSS JOIN title
         RETURNING id, user_id",
    ).bind(format!("approval-{unique}@example.invalid")).bind(format!("approval-{unique}"))
     .fetch_one(&mut *db).await?;
    let role: i32 = sqlx::query_scalar("INSERT INTO public.roles (code) VALUES ($1) RETURNING id")
        .bind(format!("approval-{unique}"))
        .fetch_one(&mut *db)
        .await?;
    let grant = sqlx::query(
        "INSERT INTO public.role_privileges (role_id, privilege_id)
         SELECT $1, id FROM public.privileges WHERE code = 'PERMISSION_DECIDE'",
    )
    .bind(role)
    .execute(&mut *db)
    .await?;
    assert_eq!(grant.rows_affected(), 1);
    sqlx::query(
        "INSERT INTO public.assignments (user_id, role_id, is_default) VALUES ($1, $2, true)",
    )
    .bind(owner)
    .bind(role)
    .execute(&mut *db)
    .await?;
    sqlx::query(
        "INSERT INTO public.services (code, label, description, connection_schema)
         VALUES ('agent', 'Agent', '', '{}') ON CONFLICT (code) DO NOTHING",
    )
    .execute(&mut *db)
    .await?;
    let (connection_id, service_id): (i32, i32) = sqlx::query_as(
        "INSERT INTO public.connections (service_id, agent_id, active)
         SELECT id, $1, true FROM public.services WHERE code = 'agent' RETURNING id, service_id",
    )
    .bind(agent_id)
    .fetch_one(&mut *db)
    .await?;
    sqlx::query(
        "INSERT INTO public.connection_function_state (connection_id, function_name, enabled, state)
         VALUES ($1, 'team_list', true, 'ask'), ($1, 'team_members', true, 'ask')",
    ).bind(connection_id).execute(&mut *db).await?;
    let team_name = format!("Équipe synthétique {unique}");
    let team_id: i32 =
        sqlx::query_scalar("INSERT INTO public.agent_groups (name) VALUES ($1) RETURNING id")
            .bind(&team_name)
            .fetch_one(&mut *db)
            .await?;

    let proposal = DirectoryApprovalProposal {
        agent_id,
        operation_id: Uuid::new_v4(),
        context: DeepContext {
            session_id: Uuid::new_v4(),
            submission_id: Uuid::new_v4(),
            room_id: Uuid::new_v4(),
            requester_user_id: owner,
        }
        .into(),
        scope: PolicyScope {
            service_id,
            connection_id,
        },
        arguments: DirectoryApprovalInput::List(serde_json::from_value(json!({"search":unique}))?),
    };
    lock_approval_owner(&mut db, proposal.agent_id).await?;
    let request = reserve(&mut db, &encryption, &proposal).await?;
    assert_eq!(request.status, ApprovalStatus::Pending);
    assert_eq!(reserve(&mut db, &encryption, &proposal).await?, request);
    assert_eq!(
        inspect(&mut db, &encryption, &proposal, request.id).await?,
        request
    );
    assert!(matches!(
        complete(&mut db, &encryption, &proposal, request.id).await?,
        ApprovalOutcome::Pending
    ));
    let pending: (String, bool, Option<String>) = sqlx::query_as(
        "SELECT encrypted_arguments, notification_due_at IS NOT NULL, encrypted_receipt
         FROM public.service_action_authorizations WHERE id = $1",
    )
    .bind(request.id)
    .fetch_one(&mut *db)
    .await?;
    assert_eq!(
        serde_json::from_str::<Value>(&encryption.decrypt(&pending.0)?)?,
        json!({"search":unique,"offset":0,"limit":50})
    );
    assert!(pending.1 && pending.2.is_none());

    // A forged non-human grant must never consume the pending proposal.
    sqlx::query("UPDATE public.service_action_authorizations SET status='approved', decision_source='runtime_policy', decided_at=now() WHERE id=$1")
        .bind(request.id).execute(&mut *db).await?;
    assert!(matches!(
        complete(&mut db, &encryption, &proposal, request.id).await,
        Err(InferenceError::Forbidden)
    ));
    sqlx::query("UPDATE public.service_action_authorizations SET status='pending', decision_source=NULL, decided_at=NULL WHERE id=$1")
    .bind(request.id)
    .execute(&mut *db)
    .await?;
    let family = Uuid::new_v4().simple().to_string();
    sqlx::query(
        "INSERT INTO public.user_refresh_sessions (user_id, family_id, token_hash, expires_at)
         VALUES ($1,$2,$3,clock_timestamp() + interval '15 minutes')",
    )
    .bind(owner)
    .bind(&family)
    .bind(format!("synthetic-{unique}"))
    .execute(&mut *db)
    .await?;
    let mut actor = Actor {
        user: Profile {
            id: owner,
            email: format!("approval-{unique}@example.invalid"),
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
        web_session: false,
        session_family: Some(family.clone()),
        auth_version: 0,
        api_token_label: None,
        api_token_hash: None,
    };
    assert_eq!(
        answer_once(&mut db, &encryption, &proposal, request.id, &actor, true).await,
        Err(InferenceError::Forbidden)
    );
    actor.web_session = true;
    let read: i32 = sqlx::query_scalar("INSERT INTO public.roles (code) VALUES ($1) RETURNING id")
        .bind(format!("approval-read-{unique}"))
        .fetch_one(&mut *db)
        .await?;
    sqlx::query(
        "INSERT INTO public.assignments (user_id, role_id, is_default) VALUES ($1,$2,false)",
    )
    .bind(owner)
    .bind(read)
    .execute(&mut *db)
    .await?;
    actor.role_id = Some(read);
    assert_eq!(
        answer_once(&mut db, &encryption, &proposal, request.id, &actor, true).await,
        Err(InferenceError::Forbidden)
    );
    actor.role_id = None;
    assert_eq!(
        answer_once(&mut db, &encryption, &proposal, request.id, &actor, true).await,
        Err(InferenceError::Forbidden)
    );
    actor.role_id = Some(role);
    actor.auth_version += 1;
    assert_eq!(
        answer_once(&mut db, &encryption, &proposal, request.id, &actor, true).await,
        Err(InferenceError::Forbidden)
    );
    actor.auth_version -= 1;
    let outsider: i32 = sqlx::query_scalar(
        "INSERT INTO public.users (email, hashed_password, is_active) VALUES ($1,'synthetic',true) RETURNING id",
    ).bind(format!("approval-outsider-{unique}@example.invalid")).fetch_one(&mut *db).await?;
    sqlx::query(
        "INSERT INTO public.assignments (user_id, role_id, is_default) VALUES ($1,$2,true)",
    )
    .bind(outsider)
    .bind(role)
    .execute(&mut *db)
    .await?;
    actor.user.id = outsider;
    actor.session_family = None;
    assert_eq!(
        answer_once(&mut db, &encryption, &proposal, request.id, &actor, true).await,
        Err(InferenceError::Forbidden)
    );
    actor.user.id = owner;
    actor.session_family = Some(Uuid::new_v4().simple().to_string());
    assert_eq!(
        answer_once(&mut db, &encryption, &proposal, request.id, &actor, true).await,
        Err(InferenceError::Forbidden)
    );
    actor.session_family = Some(family);
    sqlx::query("UPDATE public.service_action_authorizations SET expires_at = clock_timestamp() - interval '1 second' WHERE id=$1")
        .bind(request.id).execute(&mut *db).await?;
    assert!(!answer_once(&mut db, &encryption, &proposal, request.id, &actor, true).await?);
    sqlx::query("UPDATE public.service_action_authorizations SET expires_at = NULL WHERE id=$1")
        .bind(request.id)
        .execute(&mut *db)
        .await?;
    assert!(answer_once(&mut db, &encryption, &proposal, request.id, &actor, true).await?);
    assert!(!answer_once(&mut db, &encryption, &proposal, request.id, &actor, false).await?);
    let approved_without_dispatch: bool = sqlx::query_scalar(
        "SELECT status = 'approved' AND decision_source = 'human' AND decided_at IS NOT NULL
             AND claimed_at IS NULL AND finished_at IS NULL AND encrypted_receipt IS NULL
             AND encrypted_arguments IS NOT NULL AND notification_due_at IS NULL AND wake_due_at IS NOT NULL
         FROM public.service_action_authorizations WHERE id = $1",
    ).bind(request.id).fetch_one(&mut *db).await?;
    assert!(approved_without_dispatch);
    assert_eq!(
        inspect(&mut db, &encryption, &proposal, request.id)
            .await?
            .status,
        ApprovalStatus::Approved
    );

    let mut changed_args = proposal.clone();
    changed_args.arguments = DirectoryApprovalInput::List(TeamList::default());
    assert!(matches!(
        complete(&mut db, &encryption, &changed_args, request.id).await,
        Err(InferenceError::Forbidden)
    ));
    let mut other_room = proposal.clone();
    let ApprovalContext::Deep(ref mut deep) = other_room.context else {
        panic!()
    };
    deep.room_id = Uuid::new_v4();
    assert!(matches!(
        complete(&mut db, &encryption, &other_room, request.id).await,
        Err(InferenceError::Forbidden)
    ));
    assert!(matches!(
        complete(&mut db, &encryption, &proposal, Uuid::new_v4()).await,
        Err(InferenceError::Forbidden)
    ));

    sqlx::query("DELETE FROM public.role_privileges WHERE role_id = $1")
        .bind(role)
        .execute(&mut *db)
        .await?;
    assert!(matches!(
        complete(&mut db, &encryption, &proposal, request.id).await,
        Err(InferenceError::Forbidden)
    ));
    assert_eq!(
        inspect(&mut db, &encryption, &proposal, request.id)
            .await?
            .status,
        ApprovalStatus::Approved
    );
    sqlx::query(
        "INSERT INTO public.role_privileges (role_id, privilege_id)
         SELECT $1, id FROM public.privileges WHERE code = 'PERMISSION_DECIDE'",
    )
    .bind(role)
    .execute(&mut *db)
    .await?;

    let ApprovalOutcome::Completed(content) =
        complete(&mut db, &encryption, &proposal, request.id).await?
    else {
        panic!("the exact human approval must complete its read");
    };
    let result: Value = serde_json::from_str(&content)?;
    assert_eq!(result["items"][0]["id"], team_id);
    let recorded: (bool, String) = sqlx::query_as(
        "SELECT encrypted_arguments IS NULL AND claimed_at IS NOT NULL AND finished_at IS NOT NULL, encrypted_receipt
         FROM public.service_action_authorizations WHERE id=$1 AND status='completed'",
    ).bind(request.id).fetch_one(&mut *db).await?;
    assert!(recorded.0);
    assert!(!recorded.1.contains(&team_name));
    let legacy: Value = serde_json::from_str(&encryption.decrypt(&recorded.1)?)?;
    assert_eq!(legacy.as_object().unwrap().len(), 6);
    assert!(legacy.get("members_v1").is_none());
    let members = DirectoryApprovalProposal {
        arguments: DirectoryApprovalInput::Members(serde_json::from_value(
            json!({"team_id":team_id}),
        )?),
        ..proposal.clone()
    };
    let member_request = reserve(&mut db, &encryption, &members).await?;
    assert_ne!(member_request.id, request.id);
    assert_eq!(member_request.status, ApprovalStatus::Pending);
    assert_eq!(
        answer_once(&mut db, &encryption, &members, request.id, &actor, true).await,
        Err(InferenceError::Forbidden)
    );
    assert_eq!(
        answer_once(
            &mut db,
            &encryption,
            &proposal,
            member_request.id,
            &actor,
            true
        )
        .await,
        Err(InferenceError::Forbidden)
    );
    assert!(matches!(
        complete(&mut db, &encryption, &members, member_request.id).await?,
        ApprovalOutcome::Pending
    ));
    assert!(
        answer_once(
            &mut db,
            &encryption,
            &members,
            member_request.id,
            &actor,
            true
        )
        .await?
    );
    sqlx::query(
        "INSERT INTO public.harness_execution_configurations (id,provider_code,revision,policy)
         VALUES ($1,'internal',1,'{}') ON CONFLICT (provider_code)
         DO UPDATE SET policy=EXCLUDED.policy, deleted_at=NULL",
    )
    .bind(Uuid::new_v4())
    .execute(&mut *db)
    .await?;
    for policy in [
        json!({"disabled_capabilities":["execute"]}),
        json!({"max_parallel_work_items":0}),
    ] {
        sqlx::query("UPDATE public.harness_execution_configurations SET policy=$1 WHERE provider_code='internal'")
            .bind(policy).execute(&mut *db).await?;
        assert!(matches!(
            complete(&mut db, &encryption, &members, member_request.id).await,
            Err(InferenceError::Forbidden)
        ));
        let unchanged: bool = sqlx::query_scalar(
            "SELECT status='approved' AND claimed_at IS NULL AND encrypted_receipt IS NULL
             FROM public.service_action_authorizations WHERE id=$1",
        )
        .bind(member_request.id)
        .fetch_one(&mut *db)
        .await?;
        assert!(unchanged);
    }
    sqlx::query("UPDATE public.harness_execution_configurations SET policy='{}' WHERE provider_code='internal'")
        .execute(&mut *db).await?;
    let ApprovalOutcome::Completed(members_page) =
        complete(&mut db, &encryption, &members, member_request.id).await?
    else {
        panic!("one team member page must complete");
    };
    assert_eq!(
        serde_json::from_str::<Value>(&members_page)?["team"]["id"],
        team_id
    );
    sqlx::query("UPDATE public.agent_groups SET name=$2 WHERE id=$1")
        .bind(team_id).bind(format!("Renamed {unique}")).execute(&mut *db).await?;
    verify_completed(&mut db, &encryption, &proposal, request.id, &json!(content)).await?;
    verify_completed(&mut db, &encryption, &members, member_request.id, &json!(members_page)).await?;
    assert_eq!(
        verify_completed(&mut db, &encryption, &proposal, request.id, &json!("substituted")).await,
        Err(InferenceError::Forbidden)
    );
    sqlx::query("UPDATE public.agent_groups SET deleted_at=clock_timestamp() WHERE id=$1")
        .bind(team_id)
        .execute(&mut *db)
        .await?;
    for (proof, id, page) in [(&proposal,request.id,&content),(&members,member_request.id,&members_page)] {
        assert_eq!(
            verify_completed(&mut db, &encryption, proof, id, &json!(page)).await,
            Err(InferenceError::Forbidden)
        );
    }
    let ApprovalOutcome::Completed(reused) =
        complete(&mut db, &encryption, &proposal, request.id).await?
    else {
        panic!("the completed operation must return its saved receipt");
    };
    assert_eq!(reused, content);
    let replayed: String = sqlx::query_scalar(
        "SELECT encrypted_receipt FROM public.service_action_authorizations WHERE id = $1",
    )
    .bind(request.id)
    .fetch_one(&mut *db)
    .await?;
    assert_eq!(replayed, recorded.1);
    assert!(matches!(
        complete(&mut db, &encryption, &members, member_request.id).await?,
        ApprovalOutcome::Completed(reused) if reused == members_page
    ));
    assert!(
        matches_human_history(
            &mut db,
            &encryption,
            &members,
            member_request.id,
            HumanDecision::Completed,
            Some(&members_page),
        )
        .await?
    );
    assert!(
        !matches_human_history(
            &mut db,
            &encryption,
            &proposal,
            member_request.id,
            HumanDecision::Completed,
            Some(&members_page),
        )
        .await?
    );

    let missing = DirectoryApprovalProposal {
        operation_id: Uuid::new_v4(),
        ..members
    };
    let missing_request = reserve(&mut db, &encryption, &missing).await?;
    assert!(
        answer_once(
            &mut db,
            &encryption,
            &missing,
            missing_request.id,
            &actor,
            true
        )
        .await?
    );
    assert!(matches!(
        complete(&mut db, &encryption, &missing, missing_request.id).await?,
        ApprovalOutcome::CompletedMissing
    ));
    assert!(
        matches_human_history(
            &mut db,
            &encryption,
            &missing,
            missing_request.id,
            HumanDecision::CompletedMissing,
            None,
        )
        .await?
    );
    assert!(
        !matches_human_history(
            &mut db,
            &encryption,
            &missing,
            missing_request.id,
            HumanDecision::Completed,
            Some(DirectoryReadOutcome::TeamNotFound.content()),
        )
        .await?
    );
    let ciphertext: String = sqlx::query_scalar(
        "SELECT encrypted_receipt FROM public.service_action_authorizations WHERE id=$1",
    )
    .bind(missing_request.id)
    .fetch_one(&mut *db)
    .await?;
    let mut untagged: Value = serde_json::from_str(&encryption.decrypt(&ciphertext)?)?;
    assert_eq!(
        untagged.as_object_mut().unwrap().remove("members_v1"),
        Some(json!("team_not_found"))
    );
    sqlx::query("UPDATE public.service_action_authorizations SET encrypted_receipt=$2 WHERE id=$1")
        .bind(missing_request.id)
        .bind(encryption.encrypt(&serde_json::to_string(&untagged)?))
        .execute(&mut *db)
        .await?;
    assert!(
        !matches_human_history(
            &mut db,
            &encryption,
            &missing,
            missing_request.id,
            HumanDecision::CompletedMissing,
            None,
        )
        .await?
    );
    assert!(matches!(
        complete(&mut db, &encryption, &missing, missing_request.id).await,
        Err(InferenceError::Forbidden)
    ));
    assert_eq!(
        invalidate(&mut db, &encryption, &proposal, request.id).await,
        Err(InferenceError::Forbidden)
    );

    let mut stopped = proposal.clone();
    stopped.operation_id = Uuid::new_v4();
    let waiting = reserve(&mut db, &encryption, &stopped).await?;
    assert_eq!(waiting.status, ApprovalStatus::Pending);
    sqlx::query(
        "UPDATE public.agents SET authorization_version=authorization_version+1 WHERE id=$1",
    )
    .bind(agent_id)
    .execute(&mut *db)
    .await?;
    assert!(matches!(
        inspect(&mut db, &encryption, &stopped, waiting.id).await,
        Err(InferenceError::Forbidden)
    ));
    assert_eq!(
        answer_once(&mut db, &encryption, &stopped, waiting.id, &actor, true).await,
        Err(InferenceError::Forbidden)
    );
    assert!(invalidate(&mut db, &encryption, &stopped, waiting.id).await?);
    assert!(!invalidate(&mut db, &encryption, &stopped, waiting.id).await?);
    let invalidated: bool = sqlx::query_scalar(
        "SELECT status = 'invalidated' AND encrypted_arguments IS NULL AND notification_due_at IS NULL
             AND wake_due_at IS NOT NULL FROM public.service_action_authorizations WHERE id=$1",
    ).bind(waiting.id).fetch_one(&mut *db).await?;
    assert!(invalidated);

    let mut denied = proposal.clone();
    denied.operation_id = Uuid::new_v4();
    let waiting = reserve(&mut db, &encryption, &denied).await?;
    assert!(answer_once(&mut db, &encryption, &denied, waiting.id, &actor, false).await?);
    assert!(!answer_once(&mut db, &encryption, &denied, waiting.id, &actor, true).await?);
    let denied_without_dispatch: bool = sqlx::query_scalar(
        "SELECT status = 'denied' AND decision_source = 'human' AND decided_at IS NOT NULL
             AND claimed_at IS NULL AND finished_at IS NOT NULL AND encrypted_receipt IS NULL
             AND encrypted_arguments IS NULL AND notification_due_at IS NULL AND wake_due_at IS NOT NULL
         FROM public.service_action_authorizations WHERE id = $1",
    ).bind(waiting.id).fetch_one(&mut *db).await?;
    assert!(denied_without_dispatch);

    // Decisions in either context must change only the selected account's
    // function, without invalidating the pending call that prompted them.
    for context in [proposal.context, ApprovalContext::Work {
        work_id: Uuid::new_v4(),
        run_id: Uuid::new_v4(),
        turn_id: Uuid::new_v4(),
        call_hash: [17; 32],
        requester_user_id: owner,
    }] {
        for allow in [true, false] {
            let mut action = proposal.clone();
            action.operation_id = Uuid::new_v4();
            action.context = context;
            action.arguments = DirectoryApprovalInput::List(serde_json::from_value(
                json!({"search": action.operation_id.to_string()}),
            )?);
            let pending = reserve(&mut db, &encryption, &action).await?;
            let proof = pending.proof.expect("approval proof");
            assert!(can_remember(&mut db, &encryption, &action, pending.id, proof).await?);
            assert!(answer(&mut db, &encryption, &action, pending.id, &actor, allow, Some(proof)).await?);
            let (scope, mode, source) = lock_policy_for(&mut db, agent_id, Action::List).await?;
            assert_eq!(scope, action.scope);
            assert_eq!(source, PolicySource::Connection);
            assert_eq!(mode, if allow { PolicyMode::Enabled } else { PolicyMode::Disabled });
            let result = complete(&mut db, &encryption, &action, pending.id).await?;
            assert!(matches!((allow, result), (true, ApprovalOutcome::Completed(_)) | (false, ApprovalOutcome::Closed)));
            sqlx::query("UPDATE connection_function_state SET state='ask',enabled=false
                WHERE connection_id=$1 AND function_name='team_list'")
                .bind(connection_id).execute(&mut *db).await?;
        }
    }

    db.rollback().await?;
    Ok(())
}
