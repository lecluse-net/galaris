use super::*;

#[tokio::test]
#[ignore = "requires disposable PostgreSQL after DbAdmin"]
async fn postgres_incident_deep_tool_failure_survives_replay_and_skips_stops() {
    use crate::app::inference::store::{DeepToolOutcome, settle_deep_tools};
    let pool = test_pool().await;
    let room = Room::create(&pool, "http://127.0.0.1:1/v1").await;
    let (deep, _) = room.deep(&pool, DeepDriver::ClaudeEmbedded).await;
    let run = deep.submission_id;
    let call = Uuid::new_v4();
    let pending = |name: &str| json!({"id":Uuid::new_v4(),"name":name,"status":"pending"});
    let failed = pending("file_read");
    let declined = pending("file_create");
    let stopped = pending("team_list");
    let mut tx = pool.begin().await.unwrap();
    sqlx::query(
        "INSERT INTO llm_calls
         (id,deep_submission_id,agent_run_id,agent_id,provider_name,requested_model,
          effective_model,status,stream,request_messages,prompt,system_prompt,response_text,
          reasoning,tool_calls,usage,input_tokens,output_tokens,total_tokens,cache_read_tokens,
          cache_write_tokens,reasoning_tokens,started_at,duration,created_at,updated_at,purpose,finish_reason)
         VALUES ($1,$2,$2,$3,'Synthetic','synthetic','synthetic','completed',false,
                 '[]','','','','',$4,'{}',0,0,0,0,0,0,now(),0,now(),now(),'conversation.deep','tool_use')",
    ).bind(call).bind(run).bind(room.agent_id).bind(json!([failed, declined, stopped]))
        .execute(&mut *tx).await.unwrap();
    for _ in 0..2 {
        settle_deep_tools(&mut tx, run, failed.clone(), DeepToolOutcome::Failed).await.unwrap();
    }
    settle_deep_tools(&mut tx, run, declined, DeepToolOutcome::Declined).await.unwrap();
    settle_deep_tools(&mut tx, run, json!({"status":"pending"}), DeepToolOutcome::Declined).await.unwrap();
    let tools: Vec<String> = sqlx::query_scalar(
        "SELECT tool_name FROM failure_incidents WHERE llm_call_id=$1 AND run_uuid=$2
         AND driver_code='claude_embedded' AND kind='tool'",
    ).bind(call).bind(run).fetch_all(&mut *tx).await.unwrap();
    assert_eq!(tools, ["file_read"]);
    tx.rollback().await.unwrap();
}

#[test]
fn historical_provider_notice_uses_only_the_recorded_status_and_known_code() {
    let mut result = json!({"metadata":{"error_code":"provider","provider_http_status":400,
        "provider_error_code":"context_length_exceeded","error":"private content"}});
    for language in ["fr", "en", "zh"] {
        let notice = round_error(language, &result, CANNOT_COMPLETE);
        assert!(notice.contains("HTTP 400") && notice.contains("context_length_exceeded"));
        assert!(!notice.contains("private"));
    }
    result["metadata"]["error_code"] = json!("deadline");
    assert_eq!(round_error("fr", &result, CANNOT_COMPLETE), "Le délai de réponse a expiré.");
    result["metadata"]["error_code"] = json!("unknown");
    assert_eq!(round_error("fr", &result, CANNOT_COMPLETE), CANNOT_COMPLETE);
}

#[test]
fn historical_tool_failure_reports_the_cause_without_echoing_untrusted_text() {
    let mut result = json!({"metadata":{"error_code":"protocol","error":"Invalid tool proposal"}});
    assert_eq!(round_error("fr", &result, CANNOT_COMPLETE), "Le modèle a proposé un appel d’outil invalide.");
    assert_eq!(round_error("fr", &result, "Specific failure"), "Specific failure");
    result["metadata"]["error"] = json!("private payload");
    for language in ["fr", "en", "zh"] {
        let notice = round_error(language, &result, CANNOT_COMPLETE);
        assert_ne!(notice, CANNOT_COMPLETE);
        assert!(!notice.contains("private"));
    }
}

#[test]
fn deep_failure_only_projects_known_diagnostics() {
    for (metadata, expected) in [
        (json!({"error_code":"deadline","provider_http_status":502}), "timeout"),
        (json!({"error_code":"protocol"}), "protocol"),
        (json!({"error_code":"forbidden"}), "access"),
        (json!({"provider_error_code":"insufficient_quota","provider_http_status":429}), "quota"),
        (json!({"provider_call_failed":true,"provider_http_status":200}), "provider"),
        (json!({"provider_error_code":"invalid_function_parameters","provider_call_failed":true}), "tool_schema"),
        (json!({"provider_http_status":600,"provider_error_code":"private"}), "runtime"),
        (json!({"error":"private HTTP 403 timeout"}), "runtime"),
    ] {
        assert_eq!(
            super::super::incident::deep_failure(metadata.as_object().unwrap()),
            json!({"code":expected,"http_status":null})
        );
    }
}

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
            "Synthetic provider timeout token='synthetic-credential'\npassword=\"{}\"\n{}public-diagnostic-end",
            "large-diagnostic-tail".repeat(4_000),
            "s".repeat(200_001)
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
            assert_eq!(trace["result"]["error_truncated"], false);
            assert!(
                trace["result"]["error"]
                    .as_str()
                    .unwrap()
                    .contains("[REDACTED]")
            );
            let payload = trace.to_string();
            assert!(payload.len() > 200_000);
            assert!(message.ends_with("public-diagnostic-end"));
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

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL integration database after DbAdmin"]
async fn postgres_deep_native_sources_recheck_agent_and_requester()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::app::{
        conversation::execution_port::checkpoint::effects::{EffectCall, EffectPolicy},
        conversation::mcp_port::native::{self, Context},
    };
    let pool = test_pool().await;
    let room = Room::create(&pool, "http://127.0.0.1:1/v1").await;
    let (claim, _) = room.deep(&pool, DeepDriver::Internal).await;
    let mut tx = pool.begin().await?;
    sqlx::query("INSERT INTO services(code,label,description,connection_schema) VALUES('galaris','Galaris','','{}'),('file_sharing','File sharing','','{}') ON CONFLICT(code) DO NOTHING").execute(&mut *tx).await?;
    let ctx = Context::Deep {
        terminal_at: None,
        key: None,
        claim: claim.clone(),
        requester: room.requester,
    };
    let call = EffectCall {
        turn_id: Uuid::new_v4(),
        operation_id: Uuid::new_v4(),
        tool_call_id: "deep-source".into(),
        tool_name: "file_read".into(),
        arguments: Default::default(),
        policy: EffectPolicy::Read,
    };
    Box::pin(
        crate::app::conversation::inference::postgres_tests::sources::check(
            &mut tx,
            &ctx,
            &call,
            room.agent_id,
            room.requester,
        ),
    )
    .await?;
    sqlx::query("INSERT INTO services(code,label,description,connection_schema) VALUES('work','Work','','{}') ON CONFLICT(code) DO NOTHING").execute(&mut *tx).await?;
    sqlx::query("INSERT INTO connections(agent_id,service_id,active) SELECT $1,id,true FROM services WHERE code='work'").bind(room.agent_id).execute(&mut *tx).await?;
    let task = Uuid::new_v4();
    sqlx::query("INSERT INTO work(id,label,agent_id,status,ai,cost,messenger_connection_id,message_group_id)
        VALUES($1,'Deep task',$2,'EXEC',true,0,$3,$4),(gen_random_uuid(),'Other room',$2,'EXEC',true,0,$3,'other')")
        .bind(task).bind(room.agent_id).bind(room.connection_id).bind(room.id.to_string()).execute(&mut *tx).await?;
    let tools = native::catalogue(&mut tx, &ctx).await?;
    assert!(
        !tools
            .iter()
            .any(|d| matches!(d.name.as_str(), "work_run" | "work_pause" | "work_cancel"))
    );
    for name in ["work_list", "work_get"] {
        let mut read = call.clone();
        read.tool_name = name.into();
        if name == "work_get" {
            read.arguments
                .insert("work_id".into(), json!(format!("galaris://work/{task}")));
        }
        let binding = &tools
            .iter()
            .find(|d| d.name == name)
            .expect("Deep Work read")
            .binding;
        let native::Outcome::Completed(value) =
            Box::pin(native::invoke(&mut tx, &ctx, binding, &read)).await?
        else {
            panic!("missing Work result")
        };
        assert!(value.to_string().contains("Deep task"), "{value}");
        assert!(!value.to_string().contains("Other room"));
        Box::pin(native::verify_receipt(
            &mut tx, &ctx, binding, &read, &value,
        ))
        .await?;
        // Project a sealed read after expiry, without reopening live tool access.
        {
            use sqlx::Acquire;
            let mut recovery = tx.begin().await?;
            let key = crate::core::crypto::Encryption::from_master_key(
                Some("synthetic deep receipt encryption key"), false,
            )?;
            let receipt = native::ToolReceipt {
                call: read.clone(),
                binding: binding.clone(),
                content: value.clone(),
                rejected: false,
                approval: None,
                catalogue_change: None,
                observed_references: None, memory_query: None,
                attachment: None,
            };
            let proof = json!(key.encrypt(&serde_json::to_string(&(&claim, room.requester, [receipt]))?));
            let origin = OriginClaim::Deep(claim.clone());
            let expiry: chrono::DateTime<chrono::Utc> = sqlx::query_scalar(
                "UPDATE deep_submissions SET lease_until=clock_timestamp() WHERE id=$1 RETURNING lease_until",
            ).bind(claim.submission_id).fetch_one(&mut *recovery).await?;
            let completed = expiry - chrono::TimeDelta::microseconds(1);
            assert!(matches!(native::catalogue(&mut recovery, &ctx).await, Err(InferenceError::Forbidden)));
            assert!(matches!(Box::pin(directory::verify(
                &mut recovery, &origin, Some(room.requester), &proof, Some(&key), expiry,
            )).await, Err(InferenceError::Forbidden)));
            Box::pin(directory::verify(
                &mut recovery, &origin, Some(room.requester), &proof, Some(&key), completed,
            )).await.expect("on-time Deep receipt survives delayed projection");
            sqlx::query("DELETE FROM messenger_room_users WHERE room_id=$1 AND user_id=$2")
                .bind(room.id).bind(room.requester_identity).execute(&mut *recovery).await?;
            assert!(matches!(Box::pin(directory::verify(
                &mut recovery, &origin, Some(room.requester), &proof, Some(&key), completed,
            )).await, Err(InferenceError::Forbidden)));
            recovery.rollback().await?;
        }
        sqlx::query("UPDATE work SET deleted_at=now() WHERE id=$1")
            .bind(task)
            .execute(&mut *tx)
            .await?;
        assert!(
            Box::pin(native::verify_receipt(
                &mut tx, &ctx, binding, &read, &value
            ))
            .await
            .is_err()
        );
        sqlx::query("UPDATE work SET deleted_at=null WHERE id=$1")
            .bind(task)
            .execute(&mut *tx)
            .await?;
    }
    sqlx::query("DELETE FROM messenger_room_users WHERE room_id=$1 AND user_id=$2")
        .bind(room.id)
        .bind(room.requester_identity)
        .execute(&mut *tx)
        .await?;
    assert!(matches!(
        native::catalogue(&mut tx, &ctx).await,
        Err(InferenceError::Forbidden)
    ));
    tx.rollback().await?;
    Ok(())
}
