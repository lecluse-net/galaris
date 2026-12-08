use crate::{
    app::{
        agent::contracts::{AIMessage, AgentEvent, ModelParameters, Output},
        harness::claude_execution::ClaudeExecution,
        llm::store::InferenceState,
    },
    core::{database, params::crypto::Encryption, settings::Settings},
};
use futures_util::StreamExt;
use std::{path::PathBuf, sync::Arc};
use tokio_util::sync::CancellationToken;

use super::*;

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_agent_work_inference_stays_with_its_lease()
-> Result<(), Box<dyn std::error::Error>> {
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let store = InferenceStore::new(pool.clone());
    let mut tx = pool.begin().await?;
    let (work, lease_token) = seed_work(&mut tx, WorkDriver::Internal).await?;
    let mut request = InferenceRequest {
        run_id: work.run_id,
        llm_id: work.model_id,
        origin: work.origin(),
        prompt: "Review the synthetic draft".into(),
        system_prompt: String::new(),
        history: Vec::new(),
        parameters: ModelParameters::default(),
        output: Output::Text,
        purpose: "agent.exec".into(),
        deadline_seconds: None,
    };
    let inference = Uuid::new_v4();
    assert_eq!(
        submit_in(&store, &mut tx, inference, &request, &work, Uuid::new_v4()).await,
        Err(InferenceError::Forbidden)
    );
    for _ in 0..2 {
        assert_eq!(
            submit_in(&store, &mut tx, inference, &request, &work, lease_token).await?,
            inference
        );
    }
    let original = request.prompt.clone();
    request.prompt = "An unrelated draft".into();
    assert!(matches!(
        submit_in(&store, &mut tx, inference, &request, &work, lease_token).await,
        Err(InferenceError::InvalidRequest(_))
    ));
    request.prompt = original;
    let snapshot = store.read_in(&mut tx, inference).await?;
    assert_eq!(snapshot.status, InferenceState::Queued);
    let proof: Value =
        sqlx::query_scalar("SELECT authority FROM public.llm_inferences WHERE id=$1")
            .bind(inference)
            .fetch_one(&mut *tx)
            .await?;
    let authority = serde_json::from_value(proof)?;
    let scope = authorize_call(&mut tx, inference, &request, &authority).await?;
    assert_eq!(scope.work_id, work.work_id);
    assert_eq!(scope.work_attempt_id, work.attempt_id);
    assert_eq!(scope.agent_id, work.agent_id);
    assert_eq!(scope.lease_token, lease_token);
    assert!(matches!(
        authorize_call(&mut tx, Uuid::new_v4(), &request, &authority).await,
        Err(InferenceError::Forbidden)
    ));
    assert!(
        record_outcome(&store, &mut tx, inference, lease_token)
            .await?
            .is_none()
    );

    // The inference journal publishes its terminal row independently. Seed
    // that outcome in this uncommitted fixture so the real worker stays idle.
    let mut outcome = AIResult::new(&request);
    outcome.result = "The synthetic draft is ready for review".into();
    outcome.messages = vec![AIMessage::text(outcome.result.clone(), "synthetic")];
    seed_terminal(&mut tx, inference, &outcome).await?;
    for _ in 0..2 {
        let accepted = record_outcome(&store, &mut tx, inference, lease_token)
            .await?
            .expect("terminal result");
        assert_eq!(accepted.result, outcome.result);
        assert_eq!(accepted.messages, outcome.messages);
    }
    let (status, result, cost, data): (String, Option<Value>, f64, Value) = sqlx::query_as(
        "SELECT t.status::text, t.execution_result, t.cost, a.data
         FROM public.work t JOIN public.work_attempts a ON a.work_id=t.id
         WHERE t.id=$1 AND a.id=$2",
    )
    .bind(work.work_id)
    .bind(work.attempt_id)
    .fetch_one(&mut *tx)
    .await?;
    assert_eq!(status, "EXEC");
    assert!(result.is_none());
    assert_eq!(cost, 0.0);
    assert_eq!(data["unrelated_evidence"], "keep");
    assert_eq!(
        data[RECEIPT_KEY],
        json!({ (inference.to_string()): { "status": "completed", "run_id": work.run_id } })
    );
    assert_eq!(data["runtime_activity"]["run_id"], json!(work.run_id));

    sqlx::query("UPDATE public.work SET lease_expires_at=clock_timestamp() WHERE id=$1")
        .bind(work.work_id)
        .execute(&mut *tx)
        .await?;
    assert!(matches!(
        authorize_call(&mut tx, inference, &request, &authority).await,
        Err(InferenceError::Forbidden)
    ));
    assert!(matches!(
        record_outcome(&store, &mut tx, inference, lease_token).await,
        Err(InferenceError::Forbidden)
    ));
    assert!(store.terminal_in(&mut tx, inference).await?.is_some());

    // The scheduler claims retries with a new attempt and lease. A resumed
    // run can retain its original run ID.
    let successor = WorkClaim {
        attempt_id: Uuid::new_v4(),
        ..work.clone()
    };
    let successor_lease = Uuid::new_v4();
    sqlx::query(
        "UPDATE public.work_attempts SET status='RETRY', finished_at=clock_timestamp() WHERE id=$1",
    )
    .bind(work.attempt_id)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO public.work_attempts (id,work_id,attempt_number,phase,status,worker_id,lease_token,data)
         SELECT $2,work_id,2,'EXEC','CLAIMED','synthetic-successor',$3,
                jsonb_build_object('agent_run',data->'agent_run')
         FROM public.work_attempts WHERE id=$1",
    )
    .bind(work.attempt_id)
    .bind(successor.attempt_id)
    .bind(successor_lease)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "UPDATE public.work SET lease_token=$2,lease_expires_at=clock_timestamp()+interval '10 minutes' WHERE id=$1",
    )
    .bind(work.work_id)
    .bind(successor_lease)
    .execute(&mut *tx)
    .await?;
    assert_eq!(
        authorize_work(&mut tx, &successor).await?.lease_token,
        successor_lease
    );
    for token in [lease_token, successor_lease] {
        assert!(matches!(
            record_outcome(&store, &mut tx, inference, token).await,
            Err(InferenceError::Forbidden)
        ));
    }
    let successor_data: Value =
        sqlx::query_scalar("SELECT data FROM public.work_attempts WHERE id=$1")
            .bind(successor.attempt_id)
            .fetch_one(&mut *tx)
            .await?;
    assert!(successor_data.get(RECEIPT_KEY).is_none());
    assert!(successor_data.get("runtime_activity").is_none());
    tx.rollback().await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_agent_work_claude_reads_the_settled_turn_without_starting_a_new_call()
-> Result<(), Box<dyn std::error::Error>> {
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let store = InferenceStore::new(pool.clone());
    let mut tx = pool.begin().await?;
    let (work, lease_token) = seed_work(&mut tx, WorkDriver::ClaudeEmbedded).await?;
    let request = InferenceRequest {
        run_id: work.run_id,
        llm_id: work.model_id,
        origin: work.origin(),
        prompt: "Review the synthetic Claude draft".into(),
        system_prompt: String::new(),
        history: Vec::new(),
        parameters: ModelParameters::default(),
        output: Output::Text,
        purpose: "agent.exec".into(),
        deadline_seconds: None,
    };
    let inference = Uuid::new_v4();
    reserve_operation(&store, &mut tx, inference, &request, &work, lease_token).await?;
    tx.commit().await?;
    let mut outcome = AIResult::new(&request);
    outcome.result = "The synthetic Claude draft was reviewed".into();
    let first = store.claim(inference).await?.expect("new manual inference");
    store.finish(&first.lease, &outcome, false).await?;

    let execution = ClaudeExecution::new(
        pool.clone(),
        Arc::new(Encryption::from_master_key(
            Some("synthetic scoped test credential key"),
            false,
        )?),
        PathBuf::from("/unavailable-for-test/claude"),
        PathBuf::from("/unavailable-for-test/workspaces"),
    );
    for _ in 0..2 {
        let events = stream_claude(
            &execution,
            &pool,
            inference,
            &work,
            lease_token,
            request.clone(),
            CancellationToken::new(),
        )
        .await?
        .collect::<Vec<_>>()
        .await;
        let [AgentEvent::Result { result }] = events.as_slice() else {
            panic!("expected exactly the settled outcome")
        };
        assert_eq!(result.result, outcome.result);
    }

    let recovered = Uuid::new_v4();
    let mut tx = pool.begin().await?;
    reserve_operation(&store, &mut tx, recovered, &request, &work, lease_token).await?;
    tx.commit().await?;
    let claim = store.claim(recovered).await?.expect("new manual inference");
    sqlx::query(
        "UPDATE public.llm_inference_attempts SET lease_expires_at=clock_timestamp() WHERE id=$1",
    )
    .bind(claim.lease.attempt_id)
    .execute(&pool)
    .await?;
    store.recover_expired().await?;
    let events = stream_claude(
        &execution,
        &pool,
        recovered,
        &work,
        lease_token,
        request,
        CancellationToken::new(),
    )
    .await?
    .collect::<Vec<_>>()
    .await;
    let [AgentEvent::Result { result }] = events.as_slice() else {
        panic!("expected one interrupted outcome from recovery")
    };
    assert!(!result.success);
    assert_eq!(result.metadata["inference_status"], json!("interrupted"));
    let calls: i64 = sqlx::query_scalar("SELECT count(*) FROM public.llm_calls WHERE work_id=$1")
        .bind(work.work_id)
        .fetch_one(&pool)
        .await?;
    assert_eq!(calls, 0);
    let status: String = sqlx::query_scalar("SELECT status::text FROM public.work WHERE id=$1")
        .bind(work.work_id)
        .fetch_one(&pool)
        .await?;
    assert_eq!(status, "EXEC");
    Ok(())
}

async fn seed_terminal(
    tx: &mut Transaction<'_, Postgres>,
    inference: Uuid,
    outcome: &AIResult,
) -> Result<(), Box<dyn std::error::Error>> {
    sqlx::query(
        "UPDATE public.llm_inference_attempts
         SET status='completed', result=$2, completed_at=clock_timestamp()
         WHERE inference_id=$1",
    )
    .bind(inference)
    .bind(serde_json::to_value(outcome)?)
    .execute(&mut **tx)
    .await?;
    sqlx::query("UPDATE public.llm_inferences SET status='completed' WHERE id=$1")
        .bind(inference)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

async fn seed_work(
    tx: &mut Transaction<'_, Postgres>,
    driver: WorkDriver,
) -> Result<(WorkClaim, Uuid), sqlx::Error> {
    let tag = Uuid::new_v4();
    let user: i32 = sqlx::query_scalar(
        "INSERT INTO public.users (email, hashed_password, is_active)
         VALUES ($1,'synthetic',true) RETURNING id",
    )
    .bind(format!("work-inference-{tag}@example.invalid"))
    .fetch_one(&mut **tx)
    .await?;
    let title: i32 = sqlx::query_scalar(
        "INSERT INTO public.titles (label, gender) VALUES ('Synthetic','F') RETURNING id",
    )
    .fetch_one(&mut **tx)
    .await?;
    let agent_id: i32 = sqlx::query_scalar(
        "INSERT INTO public.agents (code,user_id,title_id,first_name,last_name)
         VALUES ($1,$2,$3,'Synthetic','Agent') RETURNING id",
    )
    .bind(format!("work-{tag}"))
    .bind(user)
    .bind(title)
    .fetch_one(&mut **tx)
    .await?;
    let work = WorkClaim {
        work_id: Uuid::new_v4(),
        attempt_id: Uuid::new_v4(),
        run_id: Uuid::new_v4(),
        agent_id,
        model_id: 17,
        model_code: "synthetic".into(),
        reasoning_effort: None,
        executor_profile_effort: Some("standard".into()),
        request_limit: Some(5),
        driver,
    };
    let identity = json!({
        "request_run_id": work.run_id, "driver_code": driver, "model_id": work.model_id,
        "model_code": work.model_code, "reasoning_effort": null, "executor_profile_effort": "standard",
        "request_limit": work.request_limit
    });
    let lease = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.work
         (id,label,ai,cost,agent_id,requester_user_id,status,lease_token,lease_expires_at,data)
         VALUES ($1,'Synthetic Work',true,0,$2,$3,'EXEC',$4,clock_timestamp()+interval '10 minutes',$5)",
    ).bind(work.work_id).bind(agent_id).bind(user).bind(lease)
        .bind(json!({"_agent_run_identity": identity})).execute(&mut **tx).await?;
    sqlx::query(
        "INSERT INTO public.work_attempts (id,work_id,attempt_number,phase,status,worker_id,lease_token,data)
         VALUES ($1,$2,1,'EXEC','CLAIMED','synthetic',$3,$4)",
    ).bind(work.attempt_id).bind(work.work_id).bind(lease)
        .bind(json!({"agent_run": identity,"unrelated_evidence":"keep"})).execute(&mut **tx).await?;
    Ok((work, lease))
}
