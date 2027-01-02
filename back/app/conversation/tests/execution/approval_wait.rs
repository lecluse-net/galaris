use super::super::claude_queue::RESUME_WORKER;
use super::super::claude_queue::resume::{candidates, recover_unstarted, reserve_ready};
use super::*;

use sqlx::Acquire;

use crate::app::{
    conversation::execution_port::execution::{self as facade, wire},
    conversation::approval_wait::{
        Resolution, TeamListCall, holds_request, open_resume, reserve_and_park,
        reserve_scoped_and_park_with_tape, resolve_waiting,
    },
    conversation::execution_port::claude::PendingToolSession,
    services::team_directory::{PolicyScope, WIRE_NAME},
};

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_agent_claude_deep_approval_parks_and_resolves_exactly_once() {
    let pool = test_pool().await;
    let room = Room::create(&pool, "http://127.0.0.1:9/v1").await;
    let (deep, _) = room.deep(&pool, DeepDriver::ClaudeEmbedded).await;
    let encryption = Encryption::from_master_key(
        Some("synthetic Deep directory decision qualification key"),
        false,
    )
    .unwrap();
    let mut db = pool.begin().await.unwrap();
    sqlx::query(
        "UPDATE deep_sessions SET target = target || '{\"metadata\": {\"rust_native_text\": true}}'
         WHERE id = $1",
    )
    .bind(deep.session_id)
    .execute(&mut *db)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE deep_submissions SET inference_admission = inference_admission || $2 WHERE id = $1",
    )
    .bind(deep.submission_id)
    .bind(json!({"tool_call_limit": 1, "tool_calls_used": 0}))
    .execute(&mut *db)
    .await
    .unwrap();
    let role: i32 = sqlx::query_scalar("INSERT INTO public.roles (code) VALUES ($1) RETURNING id")
        .bind(format!("deep-decision-{}", room.id))
        .fetch_one(&mut *db)
        .await
        .unwrap();
    let grant = sqlx::query(
        "INSERT INTO public.role_privileges (role_id, privilege_id)
         SELECT $1, id FROM public.privileges WHERE code IN ('PERMISSION_DECIDE','CHAT_ACCESS','CHAT_SEND')",
    )
    .bind(role)
    .execute(&mut *db)
    .await
    .unwrap();
    assert_eq!(grant.rows_affected(), 3);
    sqlx::query(
        "INSERT INTO public.assignments (user_id, role_id, is_default) VALUES ($1, $2, true)",
    )
    .bind(room.requester)
    .bind(role)
    .execute(&mut *db)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO public.services (code, label, description, connection_schema)
         VALUES ('agent', 'Agent', '', '{}') ON CONFLICT (code) DO NOTHING",
    )
    .execute(&mut *db)
    .await
    .unwrap();
    let (connection_id, service_id): (i32, i32) = sqlx::query_as(
        "INSERT INTO public.connections (service_id, agent_id, active)
         SELECT id, $1, true FROM public.services WHERE code = 'agent' RETURNING id, service_id",
    )
    .bind(room.agent_id)
    .fetch_one(&mut *db)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO public.connection_function_state (connection_id, function_name, enabled, state)
         VALUES ($1, 'team_list', true, 'ask')",
    )
    .bind(connection_id)
    .execute(&mut *db)
    .await
    .unwrap();
    let scope = PolicyScope {
        connection_id,
        service_id,
    };
    let search = format!("Équipe synthétique {}", room.id);
    let team_id: i32 =
        sqlx::query_scalar("INSERT INTO public.agent_groups (name) VALUES ($1) RETURNING id")
            .bind(&search)
            .fetch_one(&mut *db)
            .await
            .unwrap();
    let call = TeamListCall {
        provider_id: "toolu_synthetic_wait".into(),
        arguments: json!({"search": search, "limit": 1})
            .as_object()
            .unwrap()
            .clone(),
    };
    let store = InferenceStore::new(pool.clone());
    let mut request = room.request(deep.origin(), deep.submission_id, "conversation.deep");
    request.deadline_seconds = Some(120.0);
    enqueue_claude_deep(&mut db, &store, deep.clone(), &request, &encryption)
        .await
        .unwrap();
    db.commit().await.unwrap();
    let original = store.claim(deep.lease_token).await.unwrap().unwrap();
    let admission = CallAdmission {
        llm_id: room.model_id,
        provider_id: room.provider_id,
        priority: 1,
        provider_name: "Synthetic provider",
        provider_code: None,
        model: "fixture-model",
        run_id: deep.submission_id,
        work_id: None,
        work_attempt_id: None,
        conversation_round_id: None,
        deep_session_id: Some(deep.session_id),
        deep_submission_id: Some(deep.submission_id),
        agent_id: Some(deep.agent_id),
        purpose: "conversation.deep",
        codex: None,
    };
    let mut db = pool.begin().await.unwrap();
    let physical = store
        .start_detached_call_in(&mut db, &original.authority, &json!({}), &admission, None)
        .await
        .unwrap();
    db.commit().await.unwrap();
    store
        .settle_detached_call(
            &physical,
            &AIResult::new(&request),
            CallAccounting::default(),
            false,
        )
        .await
        .unwrap();
    let mut db = pool.begin().await.unwrap();
    let tape = pending_fixture(&call);
    let sdk_id = tape.id();
    let request_id =
        reserve_scoped_and_park_with_tape(&mut db, &encryption, &deep, scope, call.clone(), tape)
            .await
            .unwrap();
    assert_eq!(
        reserve_and_park(&mut db, &encryption, &deep, call.clone())
            .await
            .unwrap(),
        request_id
    );
    let mut other_call = call.clone();
    other_call
        .arguments
        .insert("search".into(), json!("Autre recherche"));
    assert!(matches!(
        reserve_and_park(&mut db, &encryption, &deep, other_call).await,
        Err(InferenceError::Forbidden)
    ));
    assert!(matches!(
        authorize_deep(&mut db, &deep, Some(&encryption)).await,
        Err(InferenceError::Forbidden)
    ));
    assert!(
        holds_request(
            &mut db,
            &encryption,
            room.agent_id,
            deep.session_id,
            deep.submission_id,
            request_id,
            scope,
            Some(room.requester)
        )
        .await
        .unwrap()
    );
    assert!(
        !holds_request(
            &mut db,
            &encryption,
            room.agent_id,
            deep.session_id,
            deep.submission_id,
            request_id,
            scope,
            Some(-1)
        )
        .await
        .unwrap()
    );
    assert!(matches!(
        resolve_waiting(
            &mut db,
            &encryption,
            room.id,
            deep.submission_id,
            Uuid::new_v4()
        )
        .await,
        Err(InferenceError::Forbidden)
    ));
    assert!(
        resolve_waiting(
            &mut db,
            &encryption,
            room.id,
            deep.submission_id,
            request_id
        )
        .await
        .unwrap()
        .is_none()
    );
    let initial: (bool, i64, String, i64) = sqlx::query_as(
        "SELECT d.state = 'waiting_approval' AND d.lease_token IS NULL AND d.lease_until IS NULL
                    AND d.response_message_id IS NULL AND s.native_history IS NULL,
                (d.inference_admission->>'tool_calls_used')::bigint, d.encrypted_checkpoint,
                (SELECT count(*) FROM service_action_authorizations WHERE agent_id = s.agent_id
                 AND status = 'pending' AND encrypted_receipt IS NULL)
         FROM deep_submissions d JOIN deep_sessions s ON s.id = d.session_id WHERE d.id = $1",
    )
    .bind(deep.submission_id)
    .fetch_one(&mut *db)
    .await
    .unwrap();
    assert!(initial.0);
    assert_eq!((initial.1, initial.3), (1, 1));
    assert!(!initial.2.contains(&call.provider_id));
    assert!(
        !candidates(&mut db, None)
            .await
            .unwrap()
            .iter()
            .any(|entry| entry.request_id == request_id)
    );
    // The provider settles on another connection after the owner has
    // committed the approval. Its immutable turn must observe the pause.
    db.commit().await.unwrap();
    let mut db = pool.begin().await.unwrap();
    let mut expired = db.begin().await.unwrap();
    sqlx::query("UPDATE service_action_authorizations SET expires_at=clock_timestamp()-interval '1 second' WHERE id=$1")
        .bind(request_id)
        .execute(&mut *expired)
        .await
        .unwrap();
    let expiration = candidates(&mut expired, None)
        .await
        .unwrap()
        .into_iter()
        .find(|entry| entry.request_id == request_id)
        .unwrap();
    assert_eq!(
        reserve_ready(&mut expired, &store, &encryption, &expiration)
            .await
            .unwrap(),
        None
    );
    let expired_state: (String, Value, bool) = sqlx::query_as(
        "SELECT d.state, e.payload, a.encrypted_receipt IS NULL
         FROM public.deep_submissions d JOIN public.deep_events e ON e.submission_id=d.id
         CROSS JOIN public.service_action_authorizations a
         WHERE d.id=$1 AND e.kind='failure' AND a.id=$2",
    )
    .bind(deep.submission_id)
    .bind(request_id)
    .fetch_one(&mut *expired)
    .await
    .unwrap();
    assert_eq!(
        expired_state,
        (
            "failed".into(),
            json!({"code":"authorization_expired","http_status":null}),
            true
        )
    );
    expired.rollback().await.unwrap();

    let mut disconnected = db.begin().await.unwrap();
    sqlx::query("UPDATE connections SET active=false WHERE id=$1")
        .bind(scope.connection_id).execute(&mut *disconnected).await.unwrap();
    crate::bind_administration();
    crate::app::connection::DENY_PENDING.emit((&mut *disconnected, scope.connection_id))
        .await.unwrap().unwrap();
    let refusal = candidates(&mut disconnected, None).await.unwrap().into_iter()
        .find(|entry| entry.request_id == request_id).unwrap();
    assert!(reserve_ready(&mut disconnected, &store, &encryption, &refusal)
        .await.unwrap().is_none());
    assert!(sqlx::query_scalar::<_, bool>(
        "SELECT d.state='failed' AND a.status='denied' AND a.encrypted_receipt IS NULL
         FROM deep_submissions d CROSS JOIN service_action_authorizations a
         WHERE d.id=$1 AND a.id=$2",
    ).bind(deep.submission_id).bind(request_id).fetch_one(&mut *disconnected).await.unwrap());
    disconnected.rollback().await.unwrap();

    let mut invalidated = db.begin().await.unwrap();
    sqlx::query("UPDATE connection_function_state SET state='disabled',enabled=false WHERE connection_id=$1 AND function_name='team_list'")
        .bind(scope.connection_id)
        .execute(&mut *invalidated)
        .await
        .unwrap();
    sqlx::query("UPDATE service_action_authorizations SET status='invalidated',encrypted_arguments=NULL WHERE id=$1")
        .bind(request_id)
        .execute(&mut *invalidated)
        .await
        .unwrap();
    let revoked = candidates(&mut invalidated, None)
        .await
        .unwrap()
        .into_iter()
        .find(|entry| entry.request_id == request_id)
        .unwrap();
    assert_eq!(
        reserve_ready(&mut invalidated, &store, &encryption, &revoked)
            .await
            .unwrap(),
        None
    );
    let revoked_state: (String, Value, bool) = sqlx::query_as(
        "SELECT d.state, e.payload, a.encrypted_receipt IS NULL
         FROM public.deep_submissions d JOIN public.deep_events e ON e.submission_id=d.id
         CROSS JOIN public.service_action_authorizations a
         WHERE d.id=$1 AND e.kind='failure' AND a.id=$2",
    )
    .bind(deep.submission_id)
    .bind(request_id)
    .fetch_one(&mut *invalidated)
    .await
    .unwrap();
    assert_eq!(
        revoked_state,
        (
            "failed".into(),
            json!({"code":"access","http_status":null}),
            true
        )
    );
    invalidated.rollback().await.unwrap();

    // Until the human decision route is wired, seed its durable output only.
    let mut deny = db.begin().await.unwrap();
    sqlx::query(
        "UPDATE service_action_authorizations SET status = 'denied', decision_source = 'human',
             decided_at = clock_timestamp(), encrypted_arguments = NULL WHERE id = $1",
    )
    .bind(request_id)
    .execute(&mut *deny)
    .await
    .unwrap();
    assert!(
        candidates(&mut deny, None)
            .await
            .unwrap()
            .iter()
            .any(|entry| {
                entry.request_id == request_id
                    && entry.room_id == room.id
                    && entry.submission_id == deep.submission_id
            })
    );
    let denied = resolve_waiting(
        &mut deny,
        &encryption,
        room.id,
        deep.submission_id,
        request_id,
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(denied.outcome, Resolution::Denied);
    assert_eq!(denied.call, call);
    let denied_state: (String, bool, i64) = sqlx::query_as(
        "SELECT a.status, a.encrypted_receipt IS NULL, (d.inference_admission->>'tool_calls_used')::bigint
         FROM service_action_authorizations a CROSS JOIN deep_submissions d WHERE a.id = $1 AND d.id = $2",
    ).bind(request_id).bind(deep.submission_id).fetch_one(&mut *deny).await.unwrap();
    assert_eq!(denied_state, ("denied".into(), true, 1));
    deny.rollback().await.unwrap();

    sqlx::query(
        "UPDATE service_action_authorizations SET status = 'approved', decision_source = 'runtime_policy',
             decided_at = clock_timestamp() WHERE id = $1",
    ).bind(request_id).execute(&mut *db).await.unwrap();
    assert!(
        !candidates(&mut db, None)
            .await
            .unwrap()
            .iter()
            .any(|entry| entry.request_id == request_id)
    );
    assert!(matches!(
        resolve_waiting(
            &mut db,
            &encryption,
            room.id,
            deep.submission_id,
            request_id
        )
        .await,
        Err(InferenceError::Forbidden)
    ));
    sqlx::query("UPDATE service_action_authorizations SET decision_source = 'human' WHERE id = $1")
        .bind(request_id)
        .execute(&mut *db)
        .await
        .unwrap();
    let resolved = resolve_waiting(
        &mut db,
        &encryption,
        room.id,
        deep.submission_id,
        request_id,
    )
    .await
    .unwrap()
    .unwrap();
    let Resolution::Approved { content } = &resolved.outcome else {
        panic!("expected a directory receipt")
    };
    assert_eq!(
        serde_json::from_str::<Value>(content).unwrap()["items"][0]["id"],
        team_id
    );
    assert_eq!(resolved.call, call);
    sqlx::query("UPDATE service_action_authorizations SET wake_due_at=NULL WHERE id=$1")
        .bind(request_id)
        .execute(&mut *db)
        .await
        .unwrap();
    assert!(
        candidates(&mut db, None)
            .await
            .unwrap()
            .iter()
            .any(|entry| entry.request_id == request_id)
    );
    assert!(
        !candidates(&mut db, Some(request_id))
            .await
            .unwrap()
            .iter()
            .any(|entry| entry.request_id == request_id)
    );

    sqlx::query("UPDATE agent_groups SET deleted_at = clock_timestamp() WHERE id = $1")
        .bind(team_id)
        .execute(&mut *db)
        .await
        .unwrap();
    assert_eq!(
        resolve_waiting(
            &mut db,
            &encryption,
            room.id,
            deep.submission_id,
            request_id
        )
        .await
        .unwrap(),
        Some(resolved)
    );
    let terminal: (bool, i64, String, String, i64) = sqlx::query_as(
        "SELECT d.state = 'waiting_approval' AND d.lease_token IS NULL AND d.lease_until IS NULL
                    AND d.response_message_id IS NULL AND s.native_history IS NULL,
                (d.inference_admission->>'tool_calls_used')::bigint, d.encrypted_checkpoint, a.encrypted_receipt,
                (SELECT count(*) FROM llm_calls WHERE deep_submission_id = d.id)
         FROM deep_submissions d JOIN deep_sessions s ON s.id = d.session_id
         CROSS JOIN service_action_authorizations a WHERE d.id = $1 AND a.id = $2 AND a.status = 'completed'",
    ).bind(deep.submission_id).bind(request_id).fetch_one(&mut *db).await.unwrap();
    assert!(terminal.0);
    assert_eq!((terminal.1, terminal.4), (1, 1));
    assert_ne!(initial.2, terminal.2);
    assert!(!terminal.2.contains(&search));
    assert!(!terminal.3.contains(&search));

    let candidate = candidates(&mut db, None)
        .await
        .unwrap()
        .into_iter()
        .find(|entry| entry.request_id == request_id)
        .unwrap();
    assert_eq!(
        reserve_ready(&mut db, &store, &encryption, &candidate)
            .await
            .unwrap(),
        None
    );
    let mut parked = AIResult::new(&request);
    parked.fail(InferenceError::Unavailable(
        "Claude Deep is waiting for tool approval.",
    ));
    store.finish(&original.lease, &parked, true).await.unwrap();

    // Both physical calls consume the submission's original budget. Roll
    // back the extra fixture so the same test can then qualify reservation.
    let mut exhausted = db.begin().await.unwrap();
    store
        .start_detached_call_in(
            &mut exhausted,
            &original.authority,
            &json!({}),
            &admission,
            None,
        )
        .await
        .unwrap();
    assert_eq!(
        reserve_ready(&mut exhausted, &store, &encryption, &candidate)
            .await
            .unwrap(),
        None
    );
    let failure: (String, Value) = sqlx::query_as(
        "SELECT d.state, e.payload FROM public.deep_submissions d JOIN public.deep_events e
           ON e.submission_id=d.id WHERE d.id=$1 AND e.kind='failure'",
    )
    .bind(deep.submission_id)
    .fetch_one(&mut *exhausted)
    .await
    .unwrap();
    assert_eq!(
        failure,
        ("failed".into(), json!({"code":"quota","http_status":null}))
    );
    assert_eq!(
        profile_state(&mut exhausted, deep.lease_token).await,
        "failed"
    );
    exhausted.rollback().await.unwrap();

    let mut cancelled = db.begin().await.unwrap();
    use crate::app::conversation::deep_control;
    assert!(
        deep_control::stop(
            &mut cancelled,
            room.id,
            deep.submission_id,
            Some(&encryption)
        )
        .await
        .unwrap()
            == deep_control::Stop::Accepted
    );
    assert_eq!(
        profile_state(&mut cancelled, deep.lease_token).await,
        "cancelled"
    );
    cancelled.rollback().await.unwrap();

    let resumed = reserve_ready(&mut db, &store, &encryption, &candidate)
        .await
        .unwrap()
        .unwrap();
    assert_ne!(resumed, deep.lease_token);
    let bound: (String, Uuid, i64, i64) = sqlx::query_as(
        "SELECT state, lease_token, (inference_admission->>'request_limit')::bigint,
                 (inference_admission->>'tool_calls_used')::bigint
         FROM public.deep_submissions WHERE id=$1",
    )
    .bind(deep.submission_id)
    .fetch_one(&mut *db)
    .await
    .unwrap();
    assert_eq!(bound, ("running".into(), resumed, 2, 1));
    let mut next = deep.clone();
    next.lease_token = resumed;
    assert!(matches!(
        open_resume(&mut db, &encryption, &next).await,
        Err(InferenceError::Forbidden)
    ));
    expire_lease(&mut db, deep.submission_id).await;
    assert!(matches!(
        recover_unstarted(&mut db, &encryption, resumed).await,
        Err(InferenceError::Forbidden)
    ));
    assert!(!has_live_lease(&mut db, &next).await);
    sqlx::query("UPDATE agent_groups SET deleted_at=NULL WHERE id=$1")
        .bind(team_id)
        .execute(&mut *db)
        .await
        .unwrap();
    assert!(
        recover_unstarted(&mut db, &encryption, resumed)
            .await
            .unwrap()
    );
    assert!(has_live_lease(&mut db, &next).await);

    let mut started = db.begin().await.unwrap();
    expire_lease(&mut started, deep.submission_id).await;
    sqlx::query(
        "UPDATE llm_inference_attempts SET started_at=clock_timestamp() WHERE inference_id=$1",
    )
    .bind(resumed)
    .execute(&mut *started)
    .await
    .unwrap();
    assert!(
        !recover_unstarted(&mut started, &encryption, resumed)
            .await
            .unwrap()
    );
    assert!(!has_live_lease(&mut started, &next).await);
    started.rollback().await.unwrap();

    let mut billed = db.begin().await.unwrap();
    store
        .start_detached_call_in(
            &mut billed,
            &original.authority,
            &json!({}),
            &admission,
            None,
        )
        .await
        .unwrap();
    expire_lease(&mut billed, deep.submission_id).await;
    assert!(
        !recover_unstarted(&mut billed, &encryption, resumed)
            .await
            .unwrap()
    );
    assert!(!has_live_lease(&mut billed, &next).await);
    billed.rollback().await.unwrap();

    let mut overdue = db.begin().await.unwrap();
    expire_lease(&mut overdue, deep.submission_id).await;
    sqlx::query(
        "UPDATE llm_inferences SET deadline_at=clock_timestamp()-interval '1 second' WHERE id=$1",
    )
    .bind(resumed)
    .execute(&mut *overdue)
    .await
    .unwrap();
    assert!(
        !recover_unstarted(&mut overdue, &encryption, resumed)
            .await
            .unwrap()
    );
    assert!(!has_live_lease(&mut overdue, &next).await);
    overdue.rollback().await.unwrap();

    // The receipt and the decision still look genuine in isolation, but a
    // journal attached to another request cannot resume the SDK operation.
    let mut conflicting = db.begin().await.unwrap();
    let saved: String =
        sqlx::query_scalar("SELECT encrypted_checkpoint FROM deep_submissions WHERE id=$1")
            .bind(deep.submission_id)
            .fetch_one(&mut *conflicting)
            .await
            .unwrap();
    let mut payload: Value = serde_json::from_str(&encryption.decrypt(&saved).unwrap()).unwrap();
    payload["data"]["rust_effect_journal"]["effects"][0]["approval_request_id"] =
        json!(Uuid::new_v4());
    sqlx::query("UPDATE deep_submissions SET encrypted_checkpoint=$2 WHERE id=$1")
        .bind(deep.submission_id)
        .bind(encryption.encrypt(&payload.to_string()))
        .execute(&mut *conflicting)
        .await
        .unwrap();
    assert!(matches!(
        open_resume(&mut conflicting, &encryption, &next).await,
        Err(InferenceError::Forbidden)
    ));
    conflicting.rollback().await.unwrap();
    let continuation = open_resume(&mut db, &encryption, &next).await.unwrap();
    assert_eq!(continuation.id, sdk_id);
    assert_eq!(continuation.historical_tool_ids, [call.provider_id.clone()]);
    assert!(matches!(
        open_resume(&mut db, &encryption, &deep).await,
        Err(InferenceError::Forbidden)
    ));
    let next_inference = store.read_in(&mut db, resumed).await.unwrap();
    assert_eq!(next_inference.status, InferenceState::Queued);
    assert_eq!(next_inference.request["run_id"], json!(deep.submission_id));
    assert_eq!(next_inference.deadline_at, original.deadline_at);
    let scheduled: String =
        sqlx::query_scalar("SELECT authority->>'scheduled_worker' FROM llm_inferences WHERE id=$1")
            .bind(resumed)
            .fetch_one(&mut *db)
            .await
            .unwrap();
    assert_eq!(scheduled, RESUME_WORKER);
    assert!(matches!(
        reserve_ready(&mut db, &store, &encryption, &candidate).await,
        Err(InferenceError::Forbidden)
    ));
    let calls: i64 =
        sqlx::query_scalar("SELECT count(*) FROM llm_calls WHERE deep_submission_id=$1")
            .bind(deep.submission_id)
            .fetch_one(&mut *db)
            .await
            .unwrap();
    assert_eq!(calls, 1);
    let operations: i64 =
        sqlx::query_scalar("SELECT count(*) FROM llm_inferences WHERE request->>'run_id'=$1")
            .bind(deep.submission_id.to_string())
            .fetch_one(&mut *db)
            .await
            .unwrap();
    assert_eq!(operations, 2);
    db.rollback().await.unwrap();

    // Close the original unresolved approval for real. Reading through the
    // facade must yield the new owner state and the same provider receipt.
    let token = format!("ut_{}", Uuid::new_v4());
    sqlx::query(
        "INSERT INTO user_tokens(user_id,token_encrypted,token_hash,enabled)
         VALUES ($1,'synthetic',encode(sha256(convert_to($2,'UTF8')),'hex'),true)",
    )
    .bind(room.requester)
    .bind(&token)
    .execute(&pool)
    .await
    .unwrap();
    let state = AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: None,
        shutdown: CancellationToken::new(),
    };
    let actor =
        crate::core::user::Actor::authenticate(&state, &axum::http::HeaderMap::new(), &token)
            .await
            .unwrap();
    let ctx = facade::Context {
        pool: &pool,
        actor: &actor,
        key: Some(&encryption),
    };
    let snapshot = || {
        wire::Get::try_from(json!({
            "version":1,"type":"get","execution_id":deep.lease_token,"request_id":Uuid::new_v4()
        }))
        .unwrap()
    };
    let before = facade::get(&ctx, snapshot()).await.unwrap();
    assert_eq!(before["status"]["state"], "paused");
    assert_eq!(before["status"]["actions"], json!(["stop"]));
    assert_eq!(before["latest"]["result"]["outcome"], "paused");
    let mut db = pool.begin().await.unwrap();
    sqlx::query("UPDATE service_action_authorizations SET expires_at=clock_timestamp()-interval '1 second' WHERE id=$1")
        .bind(request_id)
        .execute(&mut *db)
        .await
        .unwrap();
    assert_eq!(
        reserve_ready(&mut db, &store, &encryption, &expiration)
            .await
            .unwrap(),
        None
    );
    db.commit().await.unwrap();
    let after = facade::get(&ctx, snapshot()).await.unwrap();
    assert_eq!(after["status"]["state"], "failed");
    assert_eq!(after["status"]["actions"], json!([]));
    assert_eq!(after["revision"], before["revision"].as_i64().unwrap() + 1);
    assert_eq!(after["latest"], before["latest"]);
}

async fn profile_state(db: &mut Transaction<'_, Postgres>, run: Uuid) -> String {
    sqlx::query_scalar(
        "SELECT s.state FROM llm_inferences i JOIN llm_execution_states s
         ON s.inference_id=i.id AND s.revision=i.revision WHERE i.id=$1",
    )
    .bind(run)
    .fetch_one(&mut **db)
    .await
    .unwrap()
}

async fn expire_lease(db: &mut Transaction<'_, Postgres>, submission: Uuid) {
    sqlx::query(
        "UPDATE deep_submissions SET lease_until=clock_timestamp()-interval '1 second' WHERE id=$1",
    )
    .bind(submission)
    .execute(&mut **db)
    .await
    .unwrap();
}

async fn has_live_lease(db: &mut Transaction<'_, Postgres>, claim: &DeepClaim) -> bool {
    sqlx::query_scalar(
        "SELECT lease_until>clock_timestamp() FROM deep_submissions WHERE id=$1 AND lease_token=$2",
    )
    .bind(claim.submission_id)
    .bind(claim.lease_token)
    .fetch_one(&mut **db)
    .await
    .unwrap()
}

fn pending_fixture(call: &TeamListCall) -> PendingToolSession {
    let scratch = Scratch::new();
    let id = Uuid::new_v4();
    let user = Uuid::new_v4();
    let notes = [
        json!({"uuid":user,"sessionId":id,"type":"user","parentUuid":null,
            "message":{"role":"user","content":"Recherche l’équipe synthétique."}}),
        json!({"uuid":Uuid::new_v4(),"sessionId":id,"type":"assistant","parentUuid":user,
        "message":{"id":"msg_synthetic","role":"assistant","content":[{
            "type":"tool_use","name":WIRE_NAME,"id":call.provider_id,"input":call.arguments,
        }]}}),
    ];
    let project: String = scratch
        .path()
        .to_string_lossy()
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' {
                ch
            } else {
                '-'
            }
        })
        .collect();
    let folder = scratch.path().join("projects").join(project);
    fs::create_dir_all(&folder).unwrap();
    fs::write(
        folder.join(format!("{id}.jsonl")),
        format!("{}\n{}\n", notes[0], notes[1]),
    )
    .unwrap();
    PendingToolSession::capture(scratch.path(), id, &call.provider_id, &call.arguments).unwrap()
}
