use super::*;

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL integration database after DbAdmin"]
async fn postgres_deep_journals_one_redacted_agent_failure_without_changing_the_outcome() {
    let pool = test_pool().await;
    let store = InferenceStore::new(pool.clone());
    for (locked, stopped) in [(false, false), (true, false), (false, true)] {
        let room = Room::create(&pool, "http://127.0.0.1:1/v1").await;
        let (deep, _) = room.deep(&pool, DeepDriver::Internal).await;
        let mut request = room.request(deep.origin(), deep.submission_id, "conversation.deep");
        request.prompt = "synthetic-prompt-never-copied".into();
        let mut tx = pool.begin().await.unwrap();
        let id = enqueue_deep(&mut tx, &store, deep.clone(), &request)
            .await
            .unwrap();
        tx.commit().await.unwrap();

        let owned = store.claim(id).await.unwrap().unwrap();
        let mut tx = pool.begin().await.unwrap();
        let authority = authorize_call(&mut tx, id, &request, &owned.authority, None)
            .await
            .unwrap();
        assert_eq!(authority.deep_submission_id, Some(deep.submission_id));
        let call = store
            .start_call_in(
                &mut tx,
                &owned.lease,
                &CallAdmission {
                    llm_id: room.model_id,
                    provider_id: room.provider_id,
                    provider_code: None,
                    provider_name: "Synthetic",
                    model: "fixture-model",
                    run_id: request.run_id,
                    work_id: None,
                    work_attempt_id: None,
                    conversation_round_id: None,
                    deep_session_id: authority.deep_session_id,
                    deep_submission_id: authority.deep_submission_id,
                    agent_id: Some(room.agent_id),
                    purpose: &request.purpose,
                    priority: 1,
                    codex: None,
                },
            )
            .await
            .unwrap();
        tx.commit().await.unwrap();

        let full_error = format!(
            "Synthetic provider timeout token='synthetic-credential'\npassword=\"{}\"",
            "large-diagnostic-tail".repeat(4_000)
        );
        let mut failure = AIResult::new(&request);
        failure.fail(InferenceError::Provider("Synthetic provider timeout"));
        failure.metadata.insert("error".into(), json!(&full_error));
        assert_eq!(
            store
                .settle_call(
                    &owned.lease,
                    call,
                    &failure,
                    CallAccounting::default(),
                    false,
                )
                .await
                .unwrap(),
            InferenceState::Failed,
        );
        if stopped {
            sqlx::query("UPDATE deep_submissions SET stop_requested=true WHERE id=$1")
                .bind(deep.submission_id)
                .execute(&pool)
                .await
                .unwrap();
        }
        let mut competing = pool.begin().await.unwrap();
        if locked {
            sqlx::query("LOCK TABLE failure_patterns IN SHARE MODE")
                .execute(&mut *competing)
                .await
                .unwrap();
        }
        let first = tokio::time::timeout(
            Duration::from_secs(8),
            project_terminal(&pool, &store, id, None),
        )
        .await
        .expect("incident storage must not hold up the Deep outcome")
        .unwrap();
        assert_eq!(first, Projection::Recorded);
        competing.rollback().await.unwrap();
        assert_eq!(
            project_terminal(&pool, &store, id, None).await.unwrap(),
            Projection::NoLongerOwned
        );
        let saved: (String, bool, bool) = sqlx::query_as(
            "SELECT state, lease_token IS NULL, response_message_id IS NULL
             FROM deep_submissions WHERE id=$1",
        )
        .bind(deep.submission_id)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(
            saved,
            (
                (if stopped { "interrupted" } else { "failed" }).into(),
                true,
                true
            )
        );
        let failures: Vec<Value> = sqlx::query_scalar(
            "SELECT payload FROM deep_events WHERE submission_id=$1 AND kind='failure'",
        )
        .bind(deep.submission_id)
        .fetch_all(&pool)
        .await
        .unwrap();
        if stopped {
            assert!(failures.is_empty());
        } else {
            assert_eq!(failures, [json!({"code": "runtime", "http_status": null})]);
        }

        let observations: Vec<(String, String, String, String, i32, Value)> = sqlx::query_as(
            "SELECT i.idempotency_key,i.category,i.error_message,p.title,p.occurrence_count,t.payload
             FROM failure_incidents i JOIN failure_patterns p ON p.id=i.pattern_id
             JOIN failure_incident_traces t ON t.incident_id=i.id
             WHERE i.run_uuid=$1 AND i.agent_id=$2 AND i.phase='agent_run'",
        )
        .bind(deep.submission_id)
        .bind(room.agent_id)
        .fetch_all(&pool)
        .await
        .unwrap();
        if stopped || locked {
            assert!(observations.is_empty());
        } else {
            assert_eq!(observations.len(), 1);
            let (key, category, message, title, occurrences, trace) = &observations[0];
            assert_eq!(key, &format!("agent-run:{}:terminal", deep.submission_id));
            assert_eq!(category, "timeout");
            assert_eq!(*occurrences, 1);
            assert!(message.contains("[REDACTED]"));
            assert!(!message.contains("synthetic-credential"));
            assert!(!title.contains("synthetic-credential"));
            assert_eq!(trace["request"]["request_limit"], 2);
            assert_eq!(
                trace["request"]["attempt_id"],
                json!(owned.lease.attempt_id)
            );
            assert_eq!(trace["result"]["error_truncated"], true);
            assert!(
                trace["result"]["error"]
                    .as_str()
                    .unwrap()
                    .contains("[REDACTED]")
            );
            let payload = trace.to_string();
            assert!(payload.len() < 8 * 1024);
            assert!(!payload.contains("synthetic-credential"));
            assert!(!payload.contains("large-diagnostic-tail"));
            assert!(!payload.contains("synthetic-prompt-never-copied"));
            assert!(!payload.contains(&deep.lease_token.to_string()));
        }

        let accounting: (i64, i64, i64) = sqlx::query_as(
            "SELECT count(*), count(*) FILTER (WHERE c.status='failed'), count(p.call_id)
             FROM llm_calls c LEFT JOIN llm_provider_permits p ON p.call_id=c.id
             WHERE c.deep_submission_id=$1",
        )
        .bind(deep.submission_id)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(
            accounting,
            (1, 1, 0),
            "capture did not replay or bill a call"
        );
        let mut tx = pool.begin().await.unwrap();
        let (_, _, state, result) = store.terminal_in(&mut tx, id).await.unwrap().unwrap();
        assert_eq!(state, InferenceState::Failed);
        assert_eq!(result.metadata["error"], full_error);
    }
}
