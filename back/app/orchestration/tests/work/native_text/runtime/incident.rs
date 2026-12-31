use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scenario {
    Recover,
    JournalLocked,
    Cancelled,
    Refused,
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_work_terminal_incident_is_redacted_once_and_subordinate_to_work()
-> Result<(), Box<dyn std::error::Error>> {
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let store = InferenceStore::new(pool.clone());
    let mut tx = pool.begin().await?;
    let fixture = Uuid::new_v4();
    let user: i32 = sqlx::query_scalar(
        "INSERT INTO public.users (email,hashed_password,is_active)
         VALUES ($1,'synthetic',true) RETURNING id",
    )
    .bind(format!("work-incident-{fixture}@example.invalid"))
    .fetch_one(&mut *tx)
    .await?;
    let title: i32 = sqlx::query_scalar(
        "INSERT INTO public.titles (label,gender) VALUES ('Synthetic','F') RETURNING id",
    )
    .fetch_one(&mut *tx)
    .await?;
    let agent: i32 = sqlx::query_scalar(
        "INSERT INTO public.agents (code,user_id,title_id,first_name,last_name)
         VALUES ($1,$2,$3,'Synthetic','Agent') RETURNING id",
    )
    .bind(format!("work-inc-{fixture}"))
    .bind(user)
    .bind(title)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;

    for scenario in [
        Scenario::Recover,
        Scenario::JournalLocked,
        Scenario::Cancelled,
        Scenario::Refused,
    ] {
        let mut tx = pool.begin().await?;
        let (run, work_lease, request) = seed_turn(&mut tx, &store, user, agent).await?;
        tx.commit().await?;
        let claim = store.claim(run.inference_id).await?.expect("queued Work");
        let mut result = AIResult::new(&request);
        result.cost = 0.125;
        if scenario == Scenario::Refused {
            result.fail(InferenceError::Forbidden);
        } else if scenario == Scenario::Cancelled {
            result.fail(InferenceError::Cancelled);
        } else {
            result.fail(InferenceError::Provider("Synthetic Work timeout"));
            result.metadata.insert(
                "error".into(),
                json!(format!(
                    "Synthetic Work timeout. token='work-fixture-secret' {} {}",
                    request.prompt, work_lease,
                )),
            );
        }
        let state = store
            .finish(&claim.lease, &result, scenario == Scenario::Cancelled)
            .await?;
        assert_eq!(
            state,
            if scenario == Scenario::Cancelled {
                InferenceState::Interrupted
            } else {
                InferenceState::Failed
            }
        );
        if scenario == Scenario::Recover {
            sqlx::query(
                "INSERT INTO llm_calls(id,provider_name,requested_model,effective_model,status,stream,
                    request_messages,prompt,system_prompt,response_text,reasoning,tool_calls,usage,
                    input_tokens,output_tokens,total_tokens,cache_read_tokens,cache_write_tokens,
                    reasoning_tokens,started_at,duration,created_at,updated_at,agent_run_id,work_id,
                    work_attempt_id,agent_id)
                 VALUES(gen_random_uuid(),'fixture','fixture','fixture','completed',false,
                    '[]','','','','',$1,'{}',0,0,0,0,0,0,now(),0,now(),now(),$2,$3,$4,$5)",
            ).bind(json!([{"name":"browser_content","status":"pending","arguments":"private-fixture"}]))
                .bind(run.claim.run_id).bind(run.claim.work_id).bind(run.claim.attempt_id)
                .bind(agent).execute(&pool).await?;
            // The driver acknowledged the exact terminal receipt and the worker
            // died before projecting it. Reconcile from that receipt after expiry.
            let mut receipt_tx = pool.begin().await?;
            execution::record_outcome(&store, &mut receipt_tx, run.inference_id, work_lease)
                .await?
                .expect("acknowledged failure");
            sqlx::query(
                "UPDATE public.work SET lease_expires_at=clock_timestamp()-interval '1 second'
                 WHERE id=$1",
            )
            .bind(run.claim.work_id)
            .execute(&mut *receipt_tx)
            .await?;
            receipt_tx.commit().await?;
        }
        let mut journal_lock = pool.begin().await?;
        if scenario == Scenario::JournalLocked {
            sqlx::query("LOCK TABLE public.failure_patterns IN SHARE MODE")
                .execute(&mut *journal_lock)
                .await?;
        }
        assert!(matches!(
            tokio::time::timeout(
                Duration::from_secs(8),
                reconcile(&pool, &store, run.claim.work_id, false, None),
            )
            .await
            .expect("incident storage cannot hold up the Work transition")?,
            Resolution::Closed
        ));
        journal_lock.rollback().await?;
        assert!(matches!(
            reconcile(&pool, &store, run.claim.work_id, false, None).await?,
            Resolution::Retry
        ));

        let terminal: (String, String, bool, f64, Value, String, String, String) = sqlx::query_as(
            "SELECT w.status::text,a.status,w.lease_token IS NULL AND a.finished_at IS NOT NULL,
                    w.cost,w.execution_result,w.last_error,w.feedback,a.error
             FROM public.work w JOIN public.work_attempts a ON a.work_id=w.id
             WHERE w.id=$1 AND a.id=$2",
        )
        .bind(run.claim.work_id)
        .bind(run.claim.attempt_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(
            (&*terminal.0, &*terminal.1, terminal.2, terminal.3),
            ("ERROR", "ERROR", true, 0.375),
        );
        assert_eq!(terminal.4["metadata"]["inference_status"], json!(state));
        // SQL retains the state and a private reference. Only the original
        // Work can expand the provider failure for its authorized reader.
        let mut detail = terminal.4;
        assert!(detail["metadata"].get("error").is_none());
        let messages = [&terminal.5, &terminal.6, &terminal.7];
        for message in messages {
            assert_eq!(detail["failure"]["message"], message.as_str());
            assert!(!message.contains("work-fixture-secret"));
            assert!(!message.contains(&request.prompt));
            assert!(!message.contains(&work_lease.to_string()));
        }
        assert!(!detail.to_string().contains("work-fixture-secret"));
        assert!(detail["native_failure"]["body"].is_object());
        let mut db = pool.acquire().await?;
        crate::app::orchestration::work::result_content::hydrate(&mut db, run.claim.work_id, &mut detail).await?;
        drop(db);
        assert_eq!(detail["metadata"]["error"], result.metadata["error"]);

        let events: Vec<(String, String, String, Uuid, Uuid, Value)> = sqlx::query_as(
            "SELECT i.idempotency_key,i.category,i.error_message,i.work_id,i.work_attempt_id,t.payload
             FROM public.failure_incidents i
             JOIN public.failure_incident_traces t ON t.incident_id=i.id
             WHERE i.run_uuid=$1 AND i.phase='agent_run' AND i.agent_id=$2",
        )
        .bind(run.claim.run_id)
        .bind(agent)
        .fetch_all(&pool)
        .await?;
        if scenario == Scenario::Recover {
            assert_eq!(events.len(), 1);
            let (key, category, message, work, attempt, payload) = &events[0];
            assert_eq!(
                key,
                &format!(
                    "agent-run:{}:attempt:{}:terminal",
                    run.claim.run_id, run.claim.attempt_id,
                ),
            );
            assert_eq!(category, "timeout");
            assert!(message.contains("[REDACTED]"));
            assert_eq!((*work, *attempt), (run.claim.work_id, run.claim.attempt_id));
            assert_eq!(payload["request"]["request_limit"], 5);
            assert_eq!(payload["last_llm_call"]["tools"], json!([
                {"name":"browser_content","status":"pending"}
            ]));
            let evidence = format!("{message}{payload}");
            assert!(!evidence.contains("work-fixture-secret"));
            assert!(!evidence.contains(&request.prompt));
            assert!(!evidence.contains(&work_lease.to_string()));
            assert!(!evidence.contains(&claim.lease.token.to_string()));
        } else {
            assert!(events.is_empty());
        }
    }
    Ok(())
}
