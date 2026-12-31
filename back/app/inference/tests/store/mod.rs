use super::*;
use crate::{
    app::inference::contracts::{
        InferenceOrigin, InferenceRequest, ModelParameters, Output, StreamMode,
    },
    app::llm::profile_selection::FallbackModel,
    core::{database, settings::Settings},
};
use serde_json::json;

mod disconnect;

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL integration database after DbAdmin"]
async fn postgres_inference_leases_receipts_and_partial_output() {
    let settings = Settings::from_env().unwrap();
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let store = InferenceStore::new(pool.clone());
    let id = Uuid::new_v4();
    let sequence = id.simple().to_string();
    let user_id: i32 = sqlx::query_scalar(
        "INSERT INTO users(email,hashed_password,is_active) VALUES($1,'synthetic',TRUE) RETURNING id",
    ).bind(format!("inference-{sequence}@example.invalid")).fetch_one(&pool).await.unwrap();
    let provider_id: i32 = sqlx::query_scalar(
        "INSERT INTO llm_providers(name,base_url,max_concurrent_calls) VALUES($1,'http://fixture.invalid',1) RETURNING id",
    ).bind(format!("Inference fixture {sequence}")).fetch_one(&pool).await.unwrap();
    let model_id: i32 = sqlx::query_scalar(
        "INSERT INTO llms(llm_provider_id,code,llm_name,label) VALUES($1,$2,'test-model','Inference fixture') RETURNING id",
    ).bind(provider_id).bind(format!("fixture-{sequence}")).fetch_one(&pool).await.unwrap();
    let request = InferenceRequest {
        run_id: id,
        llm_id: model_id,
        origin: InferenceOrigin::Standalone,
        prompt: "Reply in one sentence".into(),
        system_prompt: "Fixture instructions".into(),
        history: vec![],
        parameters: ModelParameters::default(),
        output: Output::Text,
        purpose: "inference.fixture".into(),
        deadline_seconds: None,
    };
    let stored = serde_json::to_value(&request).unwrap();
    let authority = InferenceAuthority {
        requester_user_id: Some(user_id),
        ..Default::default()
    };
    let mut transaction = pool.begin().await.unwrap();
    store
        .create_in(&mut transaction, id, &stored, &authority, true)
        .await
        .unwrap();
    transaction.rollback().await.unwrap();
    assert!(matches!(store.read(id).await, Err(StoreError::NotFound)));
    store.create(id, &stored, &authority, true).await.unwrap();
    store.create(id, &stored, &authority, false).await.unwrap();
    let prepared = store.read(id).await.unwrap();
    assert_eq!(prepared.status, InferenceState::Prepared);
    assert_eq!(store.status(id).await.unwrap(), prepared.status);
    assert_eq!(prepared.attempts.len(), 1);
    disconnect::verify(&pool, id, prepared.attempts[0].id).await;
    assert!(prepared.request.get("origin_claim").is_none());
    assert!(
        store
            .can_access(id, Some(user_id), Some(&[]))
            .await
            .unwrap()
    );
    assert!(!store.can_access(id, None, Some(&[])).await.unwrap());
    assert!(store.claim(id).await.unwrap().is_none());
    let correlated_id = Uuid::new_v4();
    let scoped_authority = InferenceAuthority {
        requester_user_id: Some(user_id),
        origin_claim: Some(json!({"lease_token":"fixture-private-evidence"})),
        manual_driver: true,
        ..Default::default()
    };
    let mut scoped_request = stored.clone();
    scoped_request["run_id"] = json!(correlated_id);
    scoped_request["origin"] = json!({
        "kind":"conversation", "round_id":Uuid::new_v4()
    });
    store
        .create(correlated_id, &scoped_request, &scoped_authority, false)
        .await
        .unwrap();
    assert!(
        store
            .read(correlated_id)
            .await
            .unwrap()
            .request
            .get("origin_claim")
            .is_none()
    );
    assert!(matches!(
        store
            .command(correlated_id, InferenceAction::Start, Uuid::new_v4(), None)
            .await,
        Err(StoreError::Conflict(_))
    ));
    assert!(
        !store
            .pending()
            .await
            .unwrap()
            .iter()
            .any(|entry| entry.id == correlated_id)
    );
    let mut tx = pool.begin().await.unwrap();
    assert_eq!(store.status_in(&mut tx, correlated_id).await.unwrap(), InferenceState::Queued);
    let queued = store.queued_request_in(&mut tx, correlated_id).await.unwrap().unwrap();
    assert_eq!(queued, store.read_in(&mut tx, correlated_id).await.unwrap().request);
    assert!(store.queued_request_in(&mut tx, id).await.unwrap().is_none());
    tx.commit().await.unwrap();
    let manual = store.claim(correlated_id).await.unwrap().unwrap();
    let mut tx = pool.begin().await.unwrap();
    assert_eq!(store.status_in(&mut tx, correlated_id).await.unwrap(), InferenceState::Running);
    assert!(store.queued_request_in(&mut tx, correlated_id).await.unwrap().is_none());
    tx.commit().await.unwrap();
    let mut manual_result = AIResult::new(&request);
    manual_result.result = "Handled by the source driver".to_owned();
    assert_eq!(
        store
            .finish(&manual.lease, &manual_result, false)
            .await
            .unwrap(),
        InferenceState::Completed
    );

    // A standalone inference can fail without opening a physical call.
    for (error, expected) in [
        (InferenceError::Protocol("Synthetic malformed response"), 1_i64),
        (InferenceError::ModelNotFound, 0),
    ] {
        let run = Uuid::new_v4();
        let mut input = request.clone();
        input.run_id = run;
        store.create(run, &json!(input), &authority, false).await.unwrap();
        let claim = store.claim(run).await.unwrap().unwrap();
        let mut failed = AIResult::new(&input);
        failed.fail(error);
        store.finish(&claim.lease, &failed, false).await.unwrap();
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM failure_incidents WHERE phase='inference'
             AND idempotency_key=$1 AND llm_call_id IS NULL",
        )
        .bind(format!("inference:{run}:{}", claim.lease.attempt_id))
        .fetch_one(&pool).await.unwrap();
        assert_eq!(count, expected);
    }

    let start_id = Uuid::new_v4();
    assert!(matches!(
        store
            .command(id, InferenceAction::Start, start_id, Some(99))
            .await,
        Err(StoreError::Conflict(_))
    ));
    let start = store
        .command(
            id,
            InferenceAction::Start,
            start_id,
            Some(prepared.revision),
        )
        .await
        .unwrap();
    let interactive_id = Uuid::new_v4();
    scoped_request["run_id"] = json!(interactive_id);
    let automatic_authority = InferenceAuthority {
        manual_driver: false,
        ..scoped_authority
    };
    store
        .create(interactive_id, &scoped_request, &automatic_authority, false)
        .await
        .unwrap();
    let pending: Vec<_> = store
        .pending()
        .await
        .unwrap()
        .into_iter()
        .filter(|entry| [interactive_id, id].contains(&entry.id))
        .collect();
    assert_eq!(
        pending,
        [
            PendingInference {
                id: interactive_id,
                nested: false,
                interactive: true
            },
            PendingInference {
                id,
                nested: false,
                interactive: false
            },
        ]
    );
    // Keep the dialogue queued while the background request ages. Promotion
    // changes discovery order without taking the protected interactive slot.
    sqlx::query("UPDATE llm_inferences SET created_at=now()-interval '31 seconds' WHERE id=$1")
        .bind(id)
        .execute(&pool)
        .await
        .unwrap();
    let aged: Vec<_> = store
        .pending()
        .await
        .unwrap()
        .into_iter()
        .filter(|entry| [interactive_id, id].contains(&entry.id))
        .collect();
    assert_eq!(aged, [pending[1], pending[0]]);
    let pilot = InferenceStore::for_pilot(pool.clone());
    let direct = Uuid::new_v4();
    let mut direct_request = stored.clone();
    direct_request["run_id"] = json!(direct);
    store
        .create(
            direct,
            &direct_request,
            &InferenceAuthority {
                requester_user_id: Some(user_id),
                authenticated_direct: true,
                ..Default::default()
            },
            false,
        )
        .await
        .unwrap();
    let eligible: Vec<_> = pilot
        .pending()
        .await
        .unwrap()
        .into_iter()
        .map(|entry| entry.id)
        .filter(|entry| [interactive_id, id, direct].contains(entry))
        .collect();
    assert_eq!(eligible, [direct]);
    assert!(pilot.claim(interactive_id).await.unwrap().is_none());
    assert!(pilot.claim(id).await.unwrap().is_none());
    let personal = pilot.claim(direct).await.unwrap().unwrap();
    // Both clients wait on the same committed reply. A dropped client must
    // neither strand its peer nor cancel an unrelated inference.
    let shutdown = tokio_util::sync::CancellationToken::new();
    let ready = std::sync::Arc::new(tokio::sync::Notify::new());
    let (_router, _io) = crate::core::websocket::attach_with_wakeups(
        axum::Router::new(),
        crate::core::http::AppState {
            pool: pool.clone(),
            encryption: None,
            secure_cookies: false,
            shutdown: shutdown.clone(),
        },
        "https://example.invalid",
        &crate::app::realtime::POLICIES,
        vec![
            result_wakeup(),
            crate::core::websocket::Wakeup::Notice("test.ready", ready.clone()),
        ],
    );
    use std::time::Duration;
    use tokio::time::timeout;
    timeout(Duration::from_secs(5), ready.notified()).await.unwrap();
    let reply = store.wait_for_reply(direct);
    tokio::pin!(reply);
    assert!(timeout(Duration::from_millis(100), &mut reply).await.is_err());
    assert!(timeout(Duration::from_millis(100), store.wait_for_reply(direct)).await.is_err());
    let other = store.wait_for_reply(interactive_id);
    tokio::pin!(other);
    assert!(timeout(Duration::from_millis(100), &mut other).await.is_err());
    pilot
        .finish(&personal.lease, &manual_result, false)
        .await
        .unwrap();
    let (state, result) = timeout(Duration::from_secs(1), &mut reply).await.unwrap().unwrap();
    assert_eq!(state, InferenceState::Completed);
    assert_eq!(result.unwrap()["metadata"]["attempt_id"], json!(personal.lease.attempt_id));
    assert!(timeout(Duration::from_millis(100), &mut other).await.is_err());
    shutdown.cancel();
    let interactive = store.claim(interactive_id).await.unwrap().unwrap();
    store
        .finish(&interactive.lease, &manual_result, false)
        .await
        .unwrap();
    // The durable reply remains readable even with the listener stopped.
    let (state, _) = timeout(Duration::from_secs(4), &mut other).await.unwrap().unwrap();
    assert_eq!(state, InferenceState::Completed);
    assert_eq!(
        store
            .command(
                id,
                InferenceAction::Start,
                start_id,
                Some(prepared.revision)
            )
            .await
            .unwrap()
            .applied_at,
        start.applied_at
    );
    let (a, b) = tokio::join!(store.claim(id), store.claim(id));
    let claims: Vec<_> = [a.unwrap(), b.unwrap()].into_iter().flatten().collect();
    assert_eq!(claims.len(), 1);
    let lease = claims[0].lease;
    let expiry = async || sqlx::query_scalar::<_, DateTime<Utc>>(
        "SELECT lease_expires_at FROM llm_inference_attempts WHERE id=$1"
    ).bind(lease.attempt_id).fetch_one(&pool).await.unwrap();
    let initial_expiry = expiry().await;
    assert_eq!(store.recover_with_deadline().await.unwrap(), (0, Some(initial_expiry)));
    assert_eq!(store.heartbeat(&lease).await.unwrap(), ExecutionControl::Running);
    assert_eq!(expiry().await, initial_expiry);
    sqlx::query("UPDATE llm_inference_attempts SET lease_expires_at=clock_timestamp()+interval '5 seconds' WHERE id=$1")
        .bind(lease.attempt_id).execute(&pool).await.unwrap();
    let shortened = expiry().await;
    assert_eq!(store.heartbeat(&lease).await.unwrap(), ExecutionControl::Running);
    assert!(expiry().await > shortened);
    assert_eq!(
        store.heartbeat(&lease).await.unwrap(),
        ExecutionControl::Running
    );

    let admission = CallAdmission {
        llm_id: model_id,
        provider_id,
        priority: 1,
        provider_name: "Synthetic provider",
        provider_code: None,
        model: "test-model",
        run_id: id,
        work_id: None,
        work_attempt_id: None,
        conversation_round_id: None,
        deep_session_id: None,
        deep_submission_id: None,
        agent_id: None,
        purpose: &request.purpose,
        codex: None,
    };
    Box::pin(check_online_update(&store, &request, user_id, &admission)).await;
    let call_id = store.start_call(&lease, &admission).await.unwrap();
    let request_event: Value =
        sqlx::query_scalar("SELECT payload FROM llm_call_events WHERE call_id=$1 AND sequence=1")
            .bind(call_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(request_event["request"].get("origin_claim").is_none());
    assert_eq!(
        request_event["producer"],
        json!({"level":"llm_call","call_id":call_id})
    );
    store
        .append_message(
            &lease,
            call_id,
            &AIMessage::text("Partial".into(), "fixture"),
        )
        .await
        .unwrap();
    let mut snapshot = AIMessage::text("Partial updated".into(), "fixture");
    snapshot.stream_mode = StreamMode::Snapshot;
    store
        .append_message(&lease, call_id, &snapshot)
        .await
        .unwrap();

    sqlx::query("UPDATE llm_inference_attempts SET lease_expires_at = clock_timestamp() - interval '1 second' WHERE id=$1")
        .bind(lease.attempt_id).execute(&pool).await.unwrap();
    assert!(matches!(
        store.append_message(&lease, call_id, &snapshot).await,
        Err(StoreError::LostLease)
    ));
    assert_eq!(pilot.recover_expired().await.unwrap(), 0);
    assert_eq!(store.recover_expired().await.unwrap(), 1);
    assert_eq!(store.recover_expired().await.unwrap(), 0);
    let expired = store.read_events(id, lease.attempt_id, 0, 2).await.unwrap();
    assert!(expired.events.iter().all(|event| event.producer.is_none()));
    let identities: Vec<Value> = sqlx::query_scalar(
        "SELECT payload->'producer' FROM llm_call_events WHERE call_id=$1 ORDER BY sequence",
    )
    .bind(call_id)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert!(identities.len() >= 3);
    assert!(
        identities
            .iter()
            .all(|identity| identity == &request_event["producer"])
    );
    assert_eq!(expired.state, InferenceState::Interrupted);
    assert_eq!(expired.events.len(), 2);
    for (after, limit) in [(-1, 501), (0, 0), (0, -1)] {
        assert!(matches!(
            store.read_events(id, lease.attempt_id, after, limit).await,
            Err(StoreError::InvalidRequest(_))
        ));
    }
    let wide = store.read_events(id, lease.attempt_id, 0, i64::MAX).await.unwrap();
    assert_eq!(wide.events.len(), 3);
    assert!(matches!(&wide.events[2].data, EventData::Result { .. }));
    assert!(store.read_events(id, lease.attempt_id, i32::MAX, 501)
        .await.unwrap().events.is_empty());
    let cursor = expired.events.last().unwrap().sequence;
    let terminal = store
        .read_events(id, lease.attempt_id, cursor, 2)
        .await
        .unwrap();
    let [terminal] = terminal.events.as_slice() else {
        panic!("expected one terminal event")
    };
    let EventData::Result { result } = &terminal.data else {
        panic!("expected terminal result")
    };
    assert_eq!(result["result"], "Partial updated");
    assert_eq!(result["success"], false);
    assert!(
        store
            .read_events(id, lease.attempt_id, terminal.sequence, 2)
            .await
            .unwrap()
            .events
            .is_empty()
    );
    let (call_status, permits): (String, i64) = sqlx::query_as(
        "SELECT status,(SELECT count(*) FROM llm_provider_permits WHERE call_id=$1) FROM llm_calls WHERE id=$1",
    ).bind(call_id).fetch_one(&pool).await.unwrap();
    assert_eq!(call_status, "cancelled");
    assert_eq!(permits, 0);

    store
        .command(id, InferenceAction::Resume, Uuid::new_v4(), None)
        .await
        .unwrap();
    let second_lease = store.claim(id).await.unwrap().unwrap().lease;
    assert_ne!(second_lease.attempt_id, lease.attempt_id);
    assert!(matches!(
        store.heartbeat(&lease).await,
        Err(StoreError::LostLease)
    ));
    let second_call = store.start_call(&second_lease, &admission).await.unwrap();
    let mut result = AIResult::new(&request);
    result.result = "Done".into();
    result.usage.input_tokens = 13;
    result.usage.output_tokens = 3;
    let accounting = CallAccounting {
        cost: 0.125,
        inference_cost: 0.125,
        ..Default::default()
    };
    assert_eq!(
        store
            .settle_call(&second_lease, second_call, &result, accounting, false)
            .await
            .unwrap(),
        InferenceState::Completed
    );
    assert!(matches!(
        store.finish(&second_lease, &result, false).await,
        Err(StoreError::LostLease)
    ));
    let completed = store.read(id).await.unwrap();
    assert_eq!(completed.cost, 0.125);
    assert_eq!(completed.attempts[0].status, InferenceState::Interrupted);
    let (original, reply) = store.wait_for_reply(id).await.unwrap();
    assert_eq!(original, InferenceState::Interrupted);
    assert_eq!(reply, completed.attempts[0].result);
    assert_eq!(
        completed.attempts[1].result.as_ref().unwrap()["usage"]["input_tokens"],
        13
    );
    let mut connection = pool.acquire().await.unwrap();
    let (cost, usage) = usage_for_calls(&mut connection, &[second_call])
        .await
        .unwrap();
    assert_eq!(cost, 0.125);
    assert_eq!(usage.input_tokens, 13);
    let replay_id = Uuid::new_v4();
    let replay = store
        .command(id, InferenceAction::Replay, replay_id, None)
        .await
        .unwrap();
    let duplicate = store
        .command(id, InferenceAction::Replay, replay_id, None)
        .await
        .unwrap();
    assert_eq!(replay.replay_id, duplicate.replay_id);
    let replayed = store.read(replay.replay_id.unwrap()).await.unwrap();
    assert_eq!(replayed.replay_of_id, Some(id));
    assert_eq!(replayed.request["run_id"], json!(replayed.id));
    assert_eq!(
        store.read(id).await.unwrap().status,
        InferenceState::Completed
    );

    let mut detached_request = stored.clone();
    let prefix = format!("synthetic-claude-{sequence}");
    detached_request["correlation_ref"] = json!(format!("{prefix}-lease"));
    detached_request["reasoning_effort"] = json!("low");
    let mut transaction = pool.begin().await.unwrap();
    let detached = store
        .start_detached_call_in(
            &mut transaction,
            &authority,
            &detached_request,
            &admission,
            None,
        )
        .await
        .unwrap();
    transaction.commit().await.unwrap();
    let (correlation, effort): (String, String) =
        sqlx::query_as("SELECT correlation_ref,reasoning_effort FROM llm_calls WHERE id=$1")
            .bind(detached.id())
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(correlation, format!("{prefix}-lease"));
    assert_eq!(effort, "low");
    let grouped = crate::app::inference::cost::correlated_batch(&mut connection, vec![
        (correlation.clone(), vec![(detached.id(), 99.0, "completed".into(), None)]),
        (format!("{prefix}-other"), vec![]),
        (prefix, vec![]),
        (correlation, vec![]),
    ]).await.unwrap();
    assert_eq!(grouped.len(), 4);
    assert_eq!(grouped[0], grouped[2]);
    assert_eq!(grouped[0], grouped[3]);
    assert_eq!(grouped[0]["calls"], 1);
    assert_eq!(grouped[0]["running_calls"], 1);
    assert_eq!(grouped[1]["calls"], 0);
    store.renew_detached_call(&detached).await.unwrap();
    let permit_deadline = sqlx::query_scalar::<_, DateTime<Utc>>(
        "SELECT expires_at FROM llm_provider_permits WHERE call_id=$1",
    ).bind(detached.id()).fetch_one(&pool).await.unwrap();
    assert_eq!(store.recover_with_deadline().await.unwrap(), (0, Some(permit_deadline)));
    store
        .append_detached_message(&detached, &snapshot)
        .await
        .unwrap();
    sqlx::query("UPDATE llm_provider_permits SET expires_at=clock_timestamp()-interval '1 second' WHERE call_id=$1")
        .bind(detached.id()).execute(&pool).await.unwrap();
    assert!(matches!(
        store.renew_detached_call(&detached).await,
        Err(StoreError::LostLease)
    ));
    assert_eq!(pilot.recover_expired().await.unwrap(), 0);
    assert_eq!(store.recover_expired().await.unwrap(), 1);
    let detached_result: Value = sqlx::query_scalar(
        "SELECT payload->'result' FROM llm_call_events WHERE call_id=$1 AND payload->>'kind'='result'",
    ).bind(detached.id()).fetch_one(&pool).await.unwrap();
    assert_eq!(detached_result["result"], "Partial updated");
    assert_eq!(detached_result["success"], false);
    assert_eq!(detached_result["usage"]["requests"], 1);
    check_late_accounting(&store, &pool, &detached, &request).await;

    // A prior Python HTTP call can survive the final runtime change. Its
    // sequence-zero request, persisted partial text and usage must survive too.
    let mut tx = pool.begin().await.unwrap();
    let legacy = store
        .start_detached_call_in(&mut tx, &authority, &stored, &admission, None)
        .await
        .unwrap()
        .id();
    sqlx::query("UPDATE llm_call_events SET sequence=0, payload=jsonb_build_object('kind','request','request',payload->'request'),
                 created_at=clock_timestamp()-interval '2 days' WHERE call_id=$1")
        .bind(legacy).execute(&mut *tx).await.unwrap();
    sqlx::query("UPDATE llm_calls SET agent_run_id=NULL, updated_at=clock_timestamp()-interval '2 days',
                 started_at=clock_timestamp()-interval '2 days', response_text='partial', input_tokens=8, cost=0.25 WHERE id=$1")
        .bind(legacy).execute(&mut *tx).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(store.recover_expired().await.unwrap(), 0, "live permit");
    sqlx::query("UPDATE llm_provider_permits SET expires_at=clock_timestamp()-interval '1 second' WHERE call_id=$1")
        .bind(legacy).execute(&pool).await.unwrap();
    sqlx::query("UPDATE llm_calls SET updated_at=clock_timestamp() WHERE id=$1")
        .bind(legacy)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(store.recover_expired().await.unwrap(), 0, "recent activity");
    sqlx::query("UPDATE llm_calls SET updated_at=clock_timestamp()-interval '2 days',agent_run_id=$2 WHERE id=$1")
        .bind(legacy).bind(id).execute(&pool).await.unwrap();
    assert_eq!(store.recover_expired().await.unwrap(), 0, "owned by a run");
    sqlx::query("UPDATE llm_calls SET agent_run_id=NULL WHERE id=$1")
        .bind(legacy)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(pilot.recover_expired().await.unwrap(), 0);
    assert_eq!(
        store.recover_expired().await.unwrap(),
        1,
        "abandoned direct call"
    );
    assert_eq!(store.recover_expired().await.unwrap(), 0);
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT status='cancelled' AND response_text='partial' AND input_tokens=8 AND cost=0.25
         AND NOT EXISTS(SELECT 1 FROM llm_provider_permits WHERE call_id=$1)
         AND (SELECT count(*) FROM llm_call_events WHERE call_id=$1 AND payload->>'kind'='result')=1
         FROM llm_calls WHERE id=$1",
        )
        .bind(legacy)
        .fetch_one(&pool)
        .await
        .unwrap()
    );

    let fallback_id = Uuid::new_v4();
    let mut fallback_request = stored;
    fallback_request["run_id"] = json!(fallback_id);
    store
        .create(fallback_id, &fallback_request, &authority, false)
        .await
        .unwrap();
    let fallback_lease = store.claim(fallback_id).await.unwrap().unwrap().lease;
    let perplexity = CallAdmission {
        provider_code: Some("perplexity"),
        run_id: fallback_id,
        ..admission
    };
    let responses_call = store
        .start_call(&fallback_lease, &perplexity)
        .await
        .unwrap();
    let mut rejected = AIResult::new(&request);
    rejected.success = false;
    rejected
        .metadata
        .insert("error".into(), json!("Responses request rejected"));
    assert!(matches!(
        store
            .settle_protocol_rejection(&fallback_lease, responses_call, &rejected, 401)
            .await,
        Err(StoreError::InvalidRequest(_))
    ));
    assert!(
        store
            .settle_protocol_rejection(&fallback_lease, responses_call, &rejected, 422)
            .await
            .unwrap()
    );
    let first_receipt: Value = sqlx::query_scalar(
        "SELECT payload->'result' FROM llm_call_events WHERE call_id=$1 AND payload->>'kind'='result'",
    ).bind(responses_call).fetch_one(&pool).await.unwrap();
    assert_eq!(first_receipt["success"], false);
    assert_eq!(first_receipt["metadata"]["provider_http_status"], 422);
    assert_eq!(first_receipt["usage"]["requests"], 1);
    let first_status: (String, i64) = sqlx::query_as(
        "SELECT status,(SELECT count(*) FROM llm_provider_permits WHERE call_id=$1)
         FROM llm_calls WHERE id=$1",
    )
    .bind(responses_call)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(first_status, ("failed".into(), 0));
    let running = store
        .read_events(fallback_id, fallback_lease.attempt_id, 0, 10)
        .await
        .unwrap();
    assert_eq!(running.state, InferenceState::Running);
    assert!(running.events.is_empty());
    assert!(matches!(
        store.start_call(&fallback_lease, &perplexity).await,
        Err(StoreError::Conflict(_))
    ));
    let mut transaction = pool.begin().await.unwrap();
    let chat_call = store
        .start_fallback_call_in(
            &mut transaction,
            &fallback_lease,
            responses_call,
            &perplexity,
        )
        .await
        .unwrap();
    transaction.commit().await.unwrap();
    let mut duplicate = pool.begin().await.unwrap();
    assert!(matches!(
        store
            .start_fallback_call_in(&mut duplicate, &fallback_lease, responses_call, &perplexity)
            .await,
        Err(StoreError::Conflict(_))
    ));
    duplicate.rollback().await.unwrap();
    let accounting = CallAccounting {
        cost: 0.125,
        inference_cost: 0.125,
        ..CallAccounting::default()
    };
    store
        .settle_call(&fallback_lease, chat_call, &result, accounting, false)
        .await
        .unwrap();
    let finished = store
        .read_events(fallback_id, fallback_lease.attempt_id, 0, 10)
        .await
        .unwrap();
    assert_eq!(finished.state, InferenceState::Completed);
    let [terminal] = finished.events.as_slice() else {
        panic!("expected one logical terminal result after Chat fallback");
    };
    let EventData::Result { result } = &terminal.data else {
        panic!("expected logical terminal result");
    };
    assert_eq!(
        result["metadata"]["llm_call_ids"],
        json!([responses_call, chat_call])
    );
    assert_eq!(result["usage"]["requests"], 2);
    assert_eq!(result["usage"]["input_tokens"], 13);
    assert_eq!(result["cost"], 0.125);
}

async fn check_online_update(
    store: &InferenceStore,
    request: &InferenceRequest,
    user_id: i32,
    admission: &CallAdmission<'_>,
) {
    let mut request = request.clone();
    let direct = Uuid::new_v4();
    request.run_id = direct;
    let authority = InferenceAuthority {
        requester_user_id: Some(user_id),
        authenticated_direct: true,
        ..Default::default()
    };
    store.create(direct, &json!(request), &authority, false).await.unwrap();
    let old = store.claim(direct).await.unwrap().unwrap();
    let abandoned = store.start_call(&old.lease, &CallAdmission { run_id: direct, ..*admission }).await.unwrap();
    let mut attempts = store.interrupted_attempts().await.unwrap();
    attempts.retain(|(id, _)| *id == direct);
    store.resume_after_update(attempts.clone()).await;
    let resumed = store.read(direct).await.unwrap();
    let released: bool = sqlx::query_scalar(
        "SELECT status='cancelled' AND NOT EXISTS(SELECT FROM llm_provider_permits WHERE call_id=$1)
         FROM llm_calls WHERE id=$1",
    ).bind(abandoned).fetch_one(&store.pool).await.unwrap();
    assert!(released);
    assert_eq!(resumed.status, InferenceState::Queued);
    assert_eq!(resumed.attempts.len(), 2);
    assert!(matches!(store.heartbeat(&old.lease).await, Err(StoreError::LostLease)));
    let replacement = store.claim(direct).await.unwrap().unwrap();
    store.resume_after_update(attempts).await;
    assert_eq!(store.heartbeat(&replacement.lease).await.unwrap(), ExecutionControl::Running);
    let result = AIResult::new(&request);
    store.finish(&replacement.lease, &result, false).await.unwrap();
    let completed = store.read(direct).await.unwrap();
    assert_eq!(completed.attempts[0].status, InferenceState::Interrupted);
    assert_eq!(completed.attempts[1].status, InferenceState::Completed);
    assert_eq!(store.wait_for_reply(direct).await.unwrap().0, InferenceState::Interrupted);
}

async fn check_late_accounting(
    store: &InferenceStore,
    pool: &PgPool,
    call: &DetachedCall,
    request: &InferenceRequest,
) {
    use crate::app::inference::contracts::UsageQuality;
    let id = call.id();
    let end: String = sqlx::query_scalar(
        "UPDATE public.llm_calls SET deleted_at=clock_timestamp(),response_text='',
         usage=usage||'{\"trace_retention\":\"expired\"}'::jsonb
         WHERE id=$1 AND status='cancelled' RETURNING completed_at::text",
    )
    .bind(id)
    .fetch_one(pool)
    .await
    .unwrap();
    let mut result = AIResult::new(request);
    result.result = "private late result".into();
    result.usage.input_tokens = 100;
    result.usage.output_tokens = 20;
    result.usage.token_quality = UsageQuality::Exact;
    for (source, cost, expected) in [
        ("pricing", 0.00028, 0.00028),
        ("pricing", 0.012, 0.00028),
        ("provider", 0.4, 0.4),
        ("provider", 0.9, 0.4),
    ] {
        let estimated = source == "pricing";
        result.usage.cost = cost;
        result.usage.cost_quality = if estimated {
            UsageQuality::Estimated
        } else {
            UsageQuality::Exact
        };
        if !estimated {
            result.usage.input_tokens = 0;
            result.usage.output_tokens = 0;
            result.usage.token_quality = UsageQuality::Unknown;
        }
        let accounting = CallAccounting {
            cost,
            inference_cost: cost,
            cost_estimated: estimated,
            cost_evidence: Some(json!({"version":"llm-cost/v1","currency":"USD","source":source})),
            ..Default::default()
        };
        assert!(matches!(
            store
                .settle_detached_call(call, &result, accounting, false)
                .await,
            Err(StoreError::LostLease)
        ));
        let actual:(f64,bool,String,i32,i32,i64)=sqlx::query_as(
            "SELECT cost,cost_estimated,coalesce(usage#>>'{_galaris_cost,source}','unknown'),input_tokens,output_tokens,
              (SELECT count(*) FROM llm_call_events WHERE call_id=$1 AND payload->>'kind'='result')
             FROM public.llm_calls WHERE id=$1 AND deleted_at IS NOT NULL AND completed_at::text=$2
               AND status='cancelled' AND response_text='' AND usage->>'trace_retention'='expired'
               AND NOT EXISTS(SELECT FROM llm_provider_permits WHERE call_id=$1)"
        ).bind(id).bind(&end).fetch_one(pool).await.unwrap();
        assert_eq!(actual, (expected, estimated, source.into(), 100, 20, 1));
    }
}

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL integration database after DbAdmin"]
async fn postgres_frozen_profile_fallback_counts_both_physical_calls() {
    let settings = Settings::from_env().unwrap();
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let store = InferenceStore::new(pool.clone());
    let run_id = Uuid::new_v4();
    let scope = run_id.simple();
    let user_id: i32 = sqlx::query_scalar(
        "INSERT INTO users (email,hashed_password,is_active)
         VALUES ($1,'synthetic',TRUE) RETURNING id",
    )
    .bind(format!("profile-fallback-{scope}@example.invalid"))
    .fetch_one(&pool)
    .await
    .unwrap();
    let title_id: i32 = sqlx::query_scalar(
        "INSERT INTO titles (label,gender) VALUES ('Fallback fixture','X') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let agent_id: i32 = sqlx::query_scalar(
        "INSERT INTO agents (user_id,title_id,first_name,last_name,code)
         VALUES ($1,$2,'Fallback','Fixture',$3) RETURNING id",
    )
    .bind(user_id)
    .bind(title_id)
    .bind(format!("fallback-{scope}"))
    .fetch_one(&pool)
    .await
    .unwrap();
    let provider_id: i32 = sqlx::query_scalar(
        "INSERT INTO llm_providers (name,base_url,max_concurrent_calls)
         VALUES ($1,'https://provider.example.invalid/v1',1) RETURNING id",
    )
    .bind(format!("Fallback fixture {scope}"))
    .fetch_one(&pool)
    .await
    .unwrap();
    let secondary_provider_id: i32 = sqlx::query_scalar(
        "INSERT INTO llm_providers (name,base_url,max_concurrent_calls)
         VALUES ($1,'https://secondary.example.invalid/v1',1) RETURNING id",
    )
    .bind(format!("Secondary fixture {scope}"))
    .fetch_one(&pool)
    .await
    .unwrap();
    let primary_id: i32 = sqlx::query_scalar(
        "INSERT INTO llms (llm_provider_id,code,llm_name,label)
         VALUES ($1,$2,'primary','Primary') RETURNING id",
    )
    .bind(provider_id)
    .bind(format!("fallback-primary-{scope}"))
    .fetch_one(&pool)
    .await
    .unwrap();
    let secondary_id: i32 = sqlx::query_scalar(
        "INSERT INTO llms (llm_provider_id,code,llm_name,label)
         VALUES ($1,$2,'secondary','Secondary') RETURNING id",
    )
    .bind(secondary_provider_id)
    .bind(format!("fallback-secondary-{scope}"))
    .fetch_one(&pool)
    .await
    .unwrap();
    let profile_id: i32 = sqlx::query_scalar(
        "INSERT INTO llm_profiles (code,label,created_at,updated_at,text_low_llm_id)
         VALUES ($1,'Fallback fixture',now(),now(),$2) RETURNING id",
    )
    .bind(format!("fallback-profile-{scope}"))
    .bind(secondary_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    let request = InferenceRequest {
        run_id,
        llm_id: primary_id,
        origin: InferenceOrigin::Standalone,
        prompt: "Reply in one sentence".into(),
        system_prompt: String::new(),
        history: vec![],
        parameters: ModelParameters::default(),
        output: Output::Text,
        purpose: "inference.fixture".into(),
        deadline_seconds: None,
    };
    let mut stored = serde_json::to_value(&request).unwrap();
    stored["agent_id"] = json!(agent_id);
    stored["parameters"]["reasoning_effort"] = json!("high");
    stored["parameters"]["openai_previous_response_id"] = json!("primary-response");
    stored["parameters"]["temperature"] = json!(0.5);
    stored["api_request"] = json!({"request_limit": 2, "allow_profile_fallback": true});
    let authority = InferenceAuthority {
        requester_user_id: Some(user_id),
        authenticated_direct: true,
        profile_fallback: Some(FallbackModel {
            profile_id,
            llm_id: secondary_id,
            reasoning_effort: Some("low".into()),
        }),
        ..Default::default()
    };
    store
        .create(run_id, &stored, &authority, false)
        .await
        .unwrap();
    let lease = store.claim(run_id).await.unwrap().unwrap().lease;
    let primary = CallAdmission {
        llm_id: primary_id,
        provider_id,
        priority: 2,
        provider_name: "Fallback fixture",
        provider_code: None,
        model: "primary",
        run_id,
        work_id: None,
        work_attempt_id: None,
        conversation_round_id: None,
        deep_session_id: None,
        deep_submission_id: None,
        agent_id: Some(agent_id),
        purpose: &request.purpose,
        codex: None,
    };
    let first = store.start_call(&lease, &primary).await.unwrap();
    let mut result = AIResult::new(&request);
    result.success = false;
    assert!(
        !store
            .settle_profile_rejection(
                &lease,
                first,
                &result,
                CallAccounting::default(),
                ProfileFallbackReason::Http(422),
            )
            .await
            .unwrap()
    );
    assert!(
        store
            .settle_profile_rejection(
                &lease,
                first,
                &result,
                CallAccounting {
                    cost: 0.125,
                    inference_cost: 0.125,
                    ..Default::default()
                },
                ProfileFallbackReason::Http(503),
            )
            .await
            .unwrap()
    );
    let first_settlement: (String, f64, bool) = sqlx::query_as(
        "SELECT status,cost::double precision,
                 EXISTS(SELECT 1 FROM llm_provider_permits WHERE call_id=$1)
           FROM llm_calls WHERE id=$1",
    )
    .bind(first)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(first_settlement, ("failed".into(), 0.125, false));
    assert!(
        store
            .read_events(run_id, lease.attempt_id, 0, 100)
            .await
            .unwrap()
            .events
            .is_empty()
    );
    sqlx::query("UPDATE llm_profiles SET text_low_llm_id=NULL WHERE id=$1")
        .bind(profile_id)
        .execute(&pool)
        .await
        .unwrap();
    let mut transaction = pool.begin().await.unwrap();
    assert!(matches!(
        store
            .start_profile_fallback_in(&mut transaction, &lease, first, &primary)
            .await,
        Err(StoreError::Conflict(_))
    ));
    let secondary = CallAdmission {
        llm_id: secondary_id,
        provider_id: secondary_provider_id,
        provider_name: "Secondary fixture",
        model: "secondary",
        ..primary
    };
    let second = store
        .start_profile_fallback_in(&mut transaction, &lease, first, &secondary)
        .await
        .unwrap();
    transaction.commit().await.unwrap();
    let permit_provider: i32 =
        sqlx::query_scalar("SELECT provider_id FROM llm_provider_permits WHERE call_id=$1")
            .bind(second)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(permit_provider, secondary_provider_id);
    let mut duplicate = pool.begin().await.unwrap();
    assert!(matches!(
        store
            .start_profile_fallback_in(&mut duplicate, &lease, first, &secondary)
            .await,
        Err(StoreError::Conflict(_))
    ));
    duplicate.rollback().await.unwrap();
    let route: (i32, i32, String, String) = sqlx::query_as(
        "SELECT fallback_profile_id,fallback_from_llm_id,reasoning_effort,fallback_reason
         FROM llm_calls WHERE id=$1",
    )
    .bind(second)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        route,
        (
            profile_id,
            primary_id,
            "low".into(),
            "provider returned HTTP 503".into()
        )
    );
    let trace: Value = sqlx::query_scalar(
        "SELECT payload->'request' FROM llm_call_events WHERE call_id=$1 AND sequence=1",
    )
    .bind(second)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(trace["llm_id"], secondary_id);
    assert_eq!(trace["parameters"]["temperature"], 0.5);
    assert_eq!(trace["parameters"]["reasoning_effort"], "low");
    assert!(
        trace["parameters"]
            .get("openai_previous_response_id")
            .is_none()
    );
    result.success = true;
    result.result = "Done".into();
    store
        .settle_call(
            &lease,
            second,
            &result,
            CallAccounting {
                cost: 0.25,
                inference_cost: 0.25,
                ..Default::default()
            },
            false,
        )
        .await
        .unwrap();
    let finished = store.read(run_id).await.unwrap();
    let [attempt] = finished.attempts.as_slice() else {
        panic!("one logical attempt is expected for a profile fallback");
    };
    assert_eq!(attempt.call_ids, [first, second]);
    assert_eq!(attempt.result.as_ref().unwrap()["usage"]["requests"], 2);
    assert_eq!(finished.cost, 0.375);
    assert_eq!(finished.request["llm_id"], primary_id);

    let limited_id = Uuid::new_v4();
    stored["run_id"] = json!(limited_id);
    stored["api_request"]["request_limit"] = json!(1);
    let text_output = stored["output"].take();
    stored["output"] = json!({
        "kind": "registered",
        "spec": {
            "contract": "galaris.process.binary-answer/v1",
            "mode": "prompted",
            "json_schema": {
                "title": "BinaryAnswer",
                "type": "object",
                "additionalProperties": false,
                "properties": {"decision": {"title": "Decision", "type": "boolean"}},
                "required": ["decision"]
            }
        }
    });
    store
        .create(limited_id, &stored, &authority, false)
        .await
        .unwrap();
    let limited_lease = store.claim(limited_id).await.unwrap().unwrap().lease;
    let limited = CallAdmission {
        run_id: limited_id,
        ..primary
    };
    let only_call = store.start_call(&limited_lease, &limited).await.unwrap();
    result.success = false;
    result.result.clear();
    assert!(
        !store
            .settle_profile_rejection(
                &limited_lease,
                only_call,
                &result,
                CallAccounting::default(),
                ProfileFallbackReason::Transport,
            )
            .await
            .unwrap()
    );
    store
        .settle_call(
            &limited_lease,
            only_call,
            &result,
            CallAccounting::default(),
            false,
        )
        .await
        .unwrap();
    assert_eq!(
        store.read(limited_id).await.unwrap().attempts[0].call_ids,
        [only_call]
    );
    stored["output"] = text_output;

    let interrupted_id = Uuid::new_v4();
    stored["run_id"] = json!(interrupted_id);
    store
        .create(interrupted_id, &stored, &authority, false)
        .await
        .unwrap();
    let interrupted_lease = store.claim(interrupted_id).await.unwrap().unwrap().lease;
    let interrupted_primary = CallAdmission {
        run_id: interrupted_id,
        ..primary
    };
    let interrupted_secondary = CallAdmission {
        run_id: interrupted_id,
        ..secondary
    };
    let abandoned = store
        .start_call(&interrupted_lease, &interrupted_primary)
        .await
        .unwrap();
    store
        .append_message(
            &interrupted_lease,
            abandoned,
            &AIMessage::text("Abandoned fragment".into(), format!("{abandoned}:0")),
        )
        .await
        .unwrap();
    assert!(
        !store
            .settle_profile_rejection(
                &interrupted_lease,
                abandoned,
                &result,
                CallAccounting::default(),
                ProfileFallbackReason::Http(503),
            )
            .await
            .unwrap()
    );
    assert!(
        store
            .settle_profile_rejection(
                &interrupted_lease,
                abandoned,
                &result,
                CallAccounting::default(),
                ProfileFallbackReason::StreamOverload,
            )
            .await
            .unwrap()
    );
    let abandoned_result: Value = sqlx::query_scalar(
        "SELECT payload->'result' FROM llm_call_events WHERE call_id=$1 AND payload->>'kind'='result'",
    ).bind(abandoned).fetch_one(&pool).await.unwrap();
    assert_eq!(abandoned_result["result"], "Abandoned fragment");
    assert_eq!(abandoned_result["messages"][0]["success"], false);
    let mut transaction = pool.begin().await.unwrap();
    let attempted = store
        .start_profile_fallback_in(
            &mut transaction,
            &interrupted_lease,
            abandoned,
            &interrupted_secondary,
        )
        .await
        .unwrap();
    transaction.commit().await.unwrap();
    store
        .append_message(
            &interrupted_lease,
            attempted,
            &AIMessage::text("Selected fragment".into(), format!("{attempted}:0")),
        )
        .await
        .unwrap();
    store
        .settle_call(
            &interrupted_lease,
            attempted,
            &result,
            CallAccounting::default(),
            false,
        )
        .await
        .unwrap();
    let outcome = store.read(interrupted_id).await.unwrap();
    assert_eq!(outcome.status, InferenceState::Failed);
    let failed = outcome.attempts[0].result.as_ref().unwrap();
    assert_eq!(failed["result"], "Selected fragment");
    assert_eq!(failed["usage"]["requests"], 2);

    sqlx::query(
        "UPDATE llm_providers SET catalog_code='openai-chatgpt',provider_type='openai_chatgpt',
         base_url='https://chatgpt.com/backend-api/codex',user_id=$2,subscription_acknowledged=false
         WHERE id=$1",
    )
    .bind(provider_id)
    .bind(user_id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("UPDATE llms SET is_subscription=true WHERE id=$1")
        .bind(primary_id)
        .execute(&pool)
        .await
        .unwrap();
    for prepared_substitute in [true, false] {
        let run_id = Uuid::new_v4();
        let substitute_authority = InferenceAuthority {
            connection_fallback_prepared: prepared_substitute,
            requester_user_id: Some(user_id),
            authenticated_direct: true,
            profile_fallback: authority.profile_fallback.clone(),
            ..InferenceAuthority::default()
        };
        stored["run_id"] = json!(run_id);
        store
            .create(run_id, &stored, &substitute_authority, true)
            .await
            .unwrap();
        store
            .command(run_id, InferenceAction::Start, Uuid::new_v4(), None)
            .await
            .unwrap();
        let lease = store.claim(run_id).await.unwrap().unwrap().lease;
        let admission = CallAdmission {
            run_id,
            ..secondary
        };
        sqlx::query("UPDATE llm_providers SET subscription_acknowledged=true WHERE id=$1")
            .bind(provider_id)
            .execute(&pool)
            .await
            .unwrap();
        if !prepared_substitute {
            let mut denied = pool.begin().await.unwrap();
            assert!(matches!(
                store
                    .start_connection_fallback_in(&mut denied, &lease, &admission)
                    .await,
                Err(StoreError::Conflict(_))
            ));
            denied.rollback().await.unwrap();
            sqlx::query("UPDATE llm_providers SET subscription_acknowledged=false WHERE id=$1")
                .bind(provider_id)
                .execute(&pool)
                .await
                .unwrap();
        }
        let mut transaction = pool.begin().await.unwrap();
        let replacement = store
            .start_connection_fallback_in(&mut transaction, &lease, &admission)
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        let receipt: (i32, i32, i32, bool, String) = sqlx::query_as(
            "SELECT llm_id,fallback_from_llm_id,fallback_profile_id,is_subscription,fallback_reason
             FROM llm_calls WHERE id=$1",
        )
        .bind(replacement)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(
            receipt,
            (
                secondary_id,
                primary_id,
                profile_id,
                false,
                "primary model connection unavailable".into()
            )
        );
        result.success = true;
        store
            .settle_call(
                &lease,
                replacement,
                &result,
                CallAccounting::default(),
                false,
            )
            .await
            .unwrap();
        let completed = store.read(run_id).await.unwrap();
        assert_eq!(completed.attempts[0].call_ids, [replacement]);
        assert_eq!(
            completed.attempts[0].result.as_ref().unwrap()["usage"]["requests"],
            1
        );
    }
    sqlx::query("UPDATE llm_providers SET catalog_code=NULL,is_active=false WHERE id=$1")
        .bind(provider_id)
        .execute(&pool)
        .await
        .unwrap();
}
