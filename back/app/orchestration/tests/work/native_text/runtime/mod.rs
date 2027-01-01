mod incident;

use super::*;
use crate::{
    app::{
        inference::{
            contracts::{AIMessage, ModelParameters, Output},
        },
        harnesses::DriverPolicy,
        dispatch::{
            DispatchSelection, Language, WorkConstraints, work_dispatch,
        },
        orchestration::work::{
            inference::WorkClaim,
            native_text::{persist_dispatch_attempt, seed_legacy_claim},
        },
    },
    core::{database, settings::Settings},
};

fn dispatch_fixture(agent_id: i32) -> (NativeRun, InferenceRequest) {
    let DispatchSelection::Infer(choices) = work_dispatch(
        DriverPolicy::for_driver(Some("internal")).unwrap(),
        WorkConstraints {
            current_message: "Inspect this synthetic draft.",
            language: "fr",
            ..Default::default()
        },
    )
    .unwrap() else {
        panic!("automatic Work must offer more than one dispatch choice");
    };
    let claim = WorkClaim {
        work_id: Uuid::new_v4(),
        attempt_id: Uuid::new_v4(),
        run_id: Uuid::new_v4(),
        agent_id,
        model_id: 41,
        model_code: "synthetic-executor".into(),
        reasoning_effort: None,
        executor_profile_effort: Some("standard".into()),
        request_limit: Some(5),
        driver: WorkDriver::Internal,
    };
    let executor = InferenceRequest {
        run_id: claim.run_id,
        llm_id: claim.model_id,
        origin: claim.origin(),
        prompt: "Inspect this synthetic draft.".into(),
        system_prompt: "Reply in French.".into(),
        history: Vec::new(),
        parameters: ModelParameters::default(),
        output: Output::Text,
        purpose: "agent.exec".into(),
        deadline_seconds: None,
    };
    let current = WorkClaim {
        run_id: Uuid::new_v4(),
        attempt_id: Uuid::new_v4(),
        model_id: 42,
        model_code: "synthetic-dispatcher".into(),
        request_limit: Some(3),
        ..claim.clone()
    };
    let request = InferenceRequest {
        run_id: current.run_id,
        llm_id: current.model_id,
        origin: current.origin(),
        prompt: "Route the synthetic draft.".into(),
        system_prompt: String::new(),
        history: Vec::new(),
        parameters: ModelParameters {
            temperature: Some(0.0),
            max_output_tokens: Some(256),
            ..Default::default()
        },
        output: crate::app::orchestration::dispatch_output::output(&choices).unwrap(),
        purpose: "agent.dispatch".into(),
        deadline_seconds: None,
    };
    let run = NativeRun {
        inference_id: Uuid::new_v4(),
        claim: current,
        base_cost: 0.25,
        dispatch: Some(NativeDispatch {
            hints: Default::default(),
            contact_infos: Vec::new(),
            targets: None,
            choices: choices.choices().to_vec(),
            executor,
            private_executor: true,
            executor_claim: claim,
            executor_id: Uuid::new_v4(),
            language: Language::Fr,
            decision_questions: None,
        }),
    };
    (run, request)
}

#[test]
fn work_dispatch_handoff_only_accepts_a_live_permitted_execution() {
    let (run, request) = dispatch_fixture(17);
    let lease = Uuid::new_v4();
    let mut result = AIResult::new(&request);
    result.cost = 0.125;
    let dispatch = run.dispatch.as_ref().unwrap();
    for (route, effort, organization, questions, allowed) in [
        ("EXEC", "standard", "direct", json!([]), true),
        ("PLAN", "high", "direct", json!([]), false),
        ("EXEC", "high", "direct", json!([]), true),
        ("EXEC", "standard", "tracked", json!([]), true),
        ("EXEC", "standard", "clarify", json!(["What scope?"]), false),
        ("EXEC", "standard", "direct", json!(["What scope?"]), false),
    ] {
        result.structured_output = Some(json!({
            "route":route, "effort":effort, "organization":organization,
            "language":"en", "clarification_questions":questions,
        }));
        let (projection, error) =
            dispatch_projection(&run, dispatch, &result, lease, None, false);
        assert_eq!(error.is_none(), allowed, "{route}/{effort}/{organization}");
        let projection = projection.expect("valid decision");
        assert_eq!(projection["decision"]["language"], "fr");
        assert_eq!(projection["cost"], 0.125);
        assert_eq!(
            projection["decision_inference"]["inference_id"],
            json!(run.inference_id)
        );
    }
    result.structured_output =
        Some(json!({"route":"EXEC","effort":"standard","organization":"direct"}));
    assert_eq!(
        dispatch_projection(
            &run,
            dispatch,
            &result,
            lease,
            Some(DISPATCH_EXPIRED),
            false
        )
        .1
        .as_deref(),
        Some(DISPATCH_EXPIRED)
    );
    result.fail(InferenceError::Provider(
        "Synthetic decision provider failed.",
    ));
    let (projection, error) = dispatch_projection(&run, dispatch, &result, lease, None, false);
    assert!(projection.is_none());
    assert_eq!(
        error.as_deref(),
        Some("Synthetic decision provider failed.")
    );
    result.metadata.insert(
        "error".into(),
        json!(format!(
            "Refused. token='synthetic-decision' {} {}",
            request.prompt,
            lease.simple()
        )),
    );
    let (_, error) = dispatch_projection(&run, dispatch, &result, lease, None, false);
    let safe = error.unwrap();
    assert!(safe.contains("[REDACTED]"));
    assert!(!safe.contains("synthetic-decision"));
    assert!(!safe.contains(&request.prompt));
    assert!(!safe.contains(&lease.simple().to_string()));
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_work_native_recovers_durable_results_and_preserves_cancellation()
-> Result<(), Box<dyn std::error::Error>> {
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let store = InferenceStore::new(pool.clone());
    let mut tx = pool.begin().await?;
    let key = Uuid::new_v4();
    let user: i32 = sqlx::query_scalar(
        "INSERT INTO public.users (email,hashed_password,is_active)
         VALUES ($1,'synthetic',true) RETURNING id",
    )
    .bind(format!("native-work-runtime-{key}@example.invalid"))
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
    .bind(format!("work-rt-{key}"))
    .bind(user)
    .bind(title)
    .fetch_one(&mut *tx)
    .await?;
    let (completed, completed_lease, request) = seed_turn(&mut tx, &store, user, agent).await?;
    let (cancelled, _, _) = seed_turn(&mut tx, &store, user, agent).await?;
    let (unacknowledged, _, unacknowledged_request) =
        seed_turn(&mut tx, &store, user, agent).await?;
    let (late, _, late_request) = seed_turn(&mut tx, &store, user, agent).await?;
    let (detached, _, _) = seed_turn(&mut tx, &store, user, agent).await?;
    let (stopped_running, old_lease, stopped_request) =
        seed_turn(&mut tx, &store, user, agent).await?;
    let (dispatched, dispatch_request) = seed_dispatch(&mut tx, &store, user, agent).await?;
    tx.commit().await?;

    // A fresh worker reconstructs ownership from committed rows,
    // without any prior listener, process-local state or session.
    let candidates = active::owned_work_items(&pool).await?;
    let owner = candidates.iter()
        .find(|row| row.id == completed.claim.work_id)
        .expect("committed attempt is recoverable");
    assert_eq!(owner.lease, completed_lease);
    let mut observed = active::Active::default();
    assert!(observed.ready(&pool, owner));
    assert!(!observed.ready(&pool, owner));
    let held = candidates.iter()
        .find(|row| row.id == cancelled.claim.work_id)
        .expect("queued reservation");
    assert!(observed.ready(&pool, held));
    observed.needs_slot(owner.id);
    observed.needs_slot(held.id);
    // A legacy writer can update one generation without a notice.
    // The quiet peer must stay asleep until its own control or deadline.
    sqlx::query("UPDATE public.work SET revision=revision+1 WHERE id=$1")
        .bind(held.id)
        .execute(&pool)
        .await?;
    let refreshed = active::owned_work_items(&pool).await?;
    observed.retain(&refreshed);
    let ready: Vec<_> = refreshed.iter()
        .filter(|row| row.id == owner.id || row.id == held.id)
        .filter(|row| observed.ready(&pool, row))
        .map(|row| row.id)
        .collect();
    assert_eq!(ready, vec![held.id]);
    observed.needs_slot(held.id);
    let queue = active::waiting(&pool, true, &[], &[], false).await?;
    assert!(!queue.deferred.contains(&owner.id));
    assert!(!queue.remote.contains(&owner.id));
    let renewal: DateTime<Utc> = sqlx::query_scalar(
        "SELECT lease_expires_at - interval '15 seconds' FROM public.work WHERE id=$1",
    )
    .bind(owner.id)
    .fetch_one(&pool)
    .await?;
    assert!(queue.deadline.is_some_and(|due| due <= renewal));

    let interrupted = store.claim(completed.inference_id).await?.expect("initial turn");
    let attempts = crate::app::inference::worker::interrupted_attempts(&pool).await?;
    crate::app::inference::worker::resume_after_update(&pool, attempts).await;
    assert!(store.heartbeat(&interrupted.lease).await.is_err());
    let mut result = AIResult::new(&request);
    result.result = "Synthetic answer".into();
    result.messages = vec![AIMessage::text(result.result.clone(), "synthetic")];
    result.cost = 0.125;
    let claim = store
        .claim(completed.inference_id)
        .await?
        .expect("queued turn");
    store.finish(&claim.lease, &result, false).await?;
    let claim = store
        .claim(unacknowledged.inference_id)
        .await?
        .expect("queued turn");
    let mut recovered = AIResult::new(&unacknowledged_request);
    recovered.result = "Recovered synthetic answer".into();
    store.finish(&claim.lease, &recovered, false).await?;
    let mut tx = pool.begin().await?;
    assert!(
        execution::record_outcome(&store, &mut tx, completed.inference_id, completed_lease)
            .await?
            .is_some()
    );
    tx.commit().await?;
    sqlx::query(
        "UPDATE public.work SET lease_expires_at=clock_timestamp()-interval '1 second'
         WHERE id=ANY($1)",
    )
    .bind(&[completed.claim.work_id, late.claim.work_id][..])
    .execute(&pool)
    .await?;
    sqlx::query(
        "UPDATE public.work SET lease_expires_at=(
           SELECT completed_at FROM public.llm_inference_attempts WHERE inference_id=$2
         ) WHERE id=$1",
    )
    .bind(unacknowledged.claim.work_id)
    .bind(unacknowledged.inference_id)
    .execute(&pool)
    .await?;
    let claim = store.claim(late.inference_id).await?.expect("queued turn");
    let mut late_result = AIResult::new(&late_request);
    late_result.result = "Late synthetic answer".into();
    store.finish(&claim.lease, &late_result, false).await?;
    sqlx::query(
        "UPDATE public.work SET status='ERROR',cancel_requested=true,
             last_error='Synthetic operator stop',feedback='Synthetic operator stop' WHERE id=$1",
    )
    .bind(cancelled.claim.work_id)
    .execute(&pool)
    .await?;
    // Neither the silent lease expiry nor cancellation increments the
    // revision. Both still preempt a wait for a transport slot.
    let urgent = active::owned_work_items(&pool).await?;
    for id in [owner.id, held.id] {
        let current = urgent.iter().find(|row| row.id == id).expect("live owner");
        assert!(current.urgent && observed.ready(&pool, current));
        observed.needs_slot(id);
    }
    let running = store
        .claim(stopped_running.inference_id)
        .await?
        .expect("queued Work selected before emergency termination");
    let mut tx = pool.begin().await?;
    for id in [detached.claim.work_id, stopped_running.claim.work_id] {
        assert!(
            crate::app::orchestration::work::native_control::force_terminate(
                &mut tx,
                crate::app::orchestration::work::native_read::Scope {
                    user,
                    global: false,
                },
                id,
                "Synthetic force termination",
            )
            .await
            .expect("durable stop of a queued or running embedded Claude request")
            .is_some()
        );
    }
    tx.commit().await?;
    let mut late_provider_result = AIResult::new(&stopped_request);
    late_provider_result.result = "Must not become the Work result".into();
    store
        .finish(&running.lease, &late_provider_result, false)
        .await?;
    let mut tx = pool.begin().await?;
    assert!(matches!(
        execution::record_outcome(&store, &mut tx, stopped_running.inference_id, old_lease)
            .await,
        Err(InferenceError::Forbidden)
    ));
    tx.rollback().await?;
    let stopped: (String, bool, Option<String>) = sqlx::query_as(
        "SELECT status::text, execution_result IS NULL, last_error FROM public.work WHERE id=$1",
    )
    .bind(stopped_running.claim.work_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        stopped,
        (
            "ERROR".into(),
            true,
            Some("Synthetic force termination".into())
        )
    );
    for run in [&completed, &cancelled, &unacknowledged, &late] {
        // Two workers can rediscover the same attempt after a restart.
        let recover = || reconcile(&pool, &store, run.claim.work_id, false, None);
        let resolutions = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            tokio::try_join!(recover(), recover())
        })
        .await??;
        assert!(matches!(
            resolutions,
            (Resolution::Closed, Resolution::Retry) | (Resolution::Retry, Resolution::Closed)
        ));
    }
    finish_closed_attempts(&pool, &store).await?;

    let (status, revision, cost, result, owner): (String, i32, f64, Value, Option<String>) =
        sqlx::query_as(
            "SELECT status::text,revision,cost,execution_result,lease_owner
             FROM public.work WHERE id=$1",
        )
        .bind(completed.claim.work_id)
        .fetch_one(&pool)
        .await?;
    assert_eq!(status, "SUCCESS");
    assert_eq!(cost, 0.375);
    assert_eq!(result["schema_version"], "galaris.execution-result/v2");
    assert_eq!(result["result"], "Synthetic answer");
    assert!(owner.is_none());
    let (attempt_status, attempt_cost): (String, f64) =
        sqlx::query_as("SELECT status,cost FROM public.work_attempts WHERE id=$1")
            .bind(completed.claim.attempt_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(attempt_status, "SUCCESS");
    assert_eq!(attempt_cost, 0.125);
    assert!(matches!(
        reconcile(&pool, &store, completed.claim.work_id, false, None).await?,
        Resolution::Retry
    ));
    let revision_after_replay: i32 =
        sqlx::query_scalar("SELECT revision FROM public.work WHERE id=$1")
            .bind(completed.claim.work_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(revision, revision_after_replay);
    let (status, feedback, attempt_status, owner): (String, String, String, Option<String>) =
        sqlx::query_as(
            "SELECT t.status::text,t.feedback,a.status,t.lease_owner FROM public.work t
             JOIN public.work_attempts a ON a.work_id=t.id WHERE t.id=$1",
        )
        .bind(cancelled.claim.work_id)
        .fetch_one(&pool)
        .await?;
    assert_eq!(status, "ERROR");
    assert_eq!(attempt_status, "CANCELLED");
    assert_eq!(feedback, "Synthetic operator stop");
    assert!(owner.is_none());
    assert_eq!(
        store.read(cancelled.inference_id).await?.status,
        InferenceState::Stopped
    );
    let (status, projection, receipt): (String, Value, Value) = sqlx::query_as(
        "SELECT t.status::text,t.execution_result,a.data#>ARRAY[$3::text,$4::text]
         FROM public.work t JOIN public.work_attempts a ON a.work_id=t.id
         WHERE t.id=$1 AND a.id=$2",
    )
    .bind(unacknowledged.claim.work_id)
    .bind(unacknowledged.claim.attempt_id)
    .bind(execution::RECEIPT_KEY)
    .bind(unacknowledged.inference_id.to_string())
    .fetch_one(&pool)
    .await?;
    assert_eq!(status, "SUCCESS");
    assert_eq!(projection["result"], "Recovered synthetic answer");
    assert_eq!(
        receipt,
        json!({"run_id":unacknowledged.claim.run_id,"status":"completed"})
    );
    let (status, projection): (String, Option<Value>) =
        sqlx::query_as("SELECT status::text,execution_result FROM public.work WHERE id=$1")
            .bind(late.claim.work_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(status, "ERROR");
    assert!(projection.is_none());
    assert_eq!(
        store.read(late.inference_id).await?.status,
        InferenceState::Completed
    );
    let inference = store
        .claim(dispatched.inference_id)
        .await?
        .expect("queued decision");
    let mut decision = AIResult::new(&dispatch_request);
    decision.structured_output = Some(json!({
        "route":"EXEC","effort":"standard","organization":"direct","language":"fr",
    }));
    store.finish(&inference.lease, &decision, false).await?;
    sqlx::query("UPDATE public.work SET lease_expires_at=clock_timestamp() WHERE id=$1")
        .bind(dispatched.claim.work_id)
        .execute(&pool)
        .await?;
    assert!(matches!(
        reconcile(&pool, &store, dispatched.claim.work_id, false, None).await?,
        Resolution::Closed
    ));
    let projection: (String, Value, Value, f64, bool, i32, String) = sqlx::query_as(
        "SELECT status::text,dispatch_result,execution_result,cost,lease_token IS NULL,
                attempt_count,last_error FROM public.work WHERE id=$1",
    )
    .bind(dispatched.claim.work_id)
    .fetch_one(&pool)
    .await?;
    let (status, decision, output, cost, closed, attempts, error) = projection;
    assert_eq!(status, "ERROR");
    assert_eq!(decision["decision"]["route"], "EXEC");
    assert_eq!(
        decision["decision_inference"]["inference_id"],
        json!(dispatched.inference_id)
    );
    assert_eq!(output["success"], false);
    assert_eq!(
        output["metadata"]["dispatch_inference_id"],
        json!(dispatched.inference_id)
    );
    assert_eq!(cost, dispatched.base_cost);
    assert!(closed);
    assert_eq!(attempts, 1);
    assert_eq!(error, DISPATCH_EXPIRED);
    let next = dispatched.dispatch.as_ref().unwrap().executor_id;
    assert!(matches!(
        store.read(next).await,
        Err(crate::app::inference::store::StoreError::NotFound)
    ));

    let detached_journal = store.read(detached.inference_id).await?;
    assert_eq!(detached_journal.status, InferenceState::Stopped);
    assert!(detached_journal.attempts[0].started_at.is_none());
    let remaining = active::owned_work_items(&pool).await?;
    let retired = [
        detached.claim.work_id,
        completed.claim.work_id,
        stopped_running.claim.work_id,
    ];
    assert!(!remaining.iter().any(|row| retired.contains(&row.id)));
    observed.retain(&remaining);
    // A late control for a silently retired Work must not wake the queue.
    use futures_util::FutureExt;
    let crate::core::websocket::Wakeup::Observer(notify, _) =
        crate::app::work::control_wakeup()
    else {
        unreachable!()
    };
    notify(&pool, Some(("task.update", &json!({"id":held.id}))));
    assert!(observed.changed().now_or_never().is_none());
    let calls: i64 =
        sqlx::query_scalar("SELECT count(*) FROM public.llm_calls WHERE work_id=ANY($1)")
            .bind(
                &[
                    completed.claim.work_id,
                    cancelled.claim.work_id,
                    unacknowledged.claim.work_id,
                    late.claim.work_id,
                    detached.claim.work_id,
                    dispatched.claim.work_id,
                ][..],
            )
            .fetch_one(&pool)
            .await?;
    assert_eq!(calls, 0);
    pending_transports(&pool, user, agent).await?;
    parked_approval(&pool, user, agent).await?;
    Ok(())
}

async fn parked_approval(pool: &PgPool, user: i32, agent: i32) -> Result<(), sqlx::Error> {
    let request = Uuid::new_v4();
    sqlx::query(
        "WITH parked AS (
            INSERT INTO public.work
                (id,label,status,paused,ai,cost,agent_id,requester_user_id,lease_owner,data)
            VALUES ($1,'Synthetic parked tool','DISPATCH',true,false,0,$2,$3,$4,
                    jsonb_build_object('native_retry','{}'::jsonb,
                                       'pause_reasons',jsonb_build_array('approval'::text),
                                       'authorization_requests',jsonb_build_array($5::uuid)))
            RETURNING id
         )
         INSERT INTO public.service_action_authorizations
             (id,operation_key,agent_id,approver_user_id,source,capability_kind,
              capability_name,runtime,context_key,fingerprint,configuration_fingerprint,
              policy_source,mode,policy_version,preview,status,expires_at)
         SELECT $5,$5::uuid::text,$2,$3,'mcp','tool','file_create','internal','work:'||id::text,
                'synthetic','synthetic','software','ask',0,'Synthetic pending tool',
                'pending',statement_timestamp()+interval '1 hour' FROM parked",
    )
    .bind(Uuid::new_v4())
    .bind(agent)
    .bind(user)
    .bind(NATIVE_OWNER)
    .bind(request)
    .execute(pool)
    .await?;

    // Restart checks all grants. Unrelated Work traffic leaves the
    // unanswered request asleep, but expiry or a committed answer wakes it.
    assert!(active::waiting(pool, true, &[], &[], true).await?.approvals);
    assert!(!active::waiting(pool, true, &[], &[], false).await?.approvals);
    for (status, seconds) in [("pending", -1_i32), ("approved", 60)] {
        sqlx::query("UPDATE public.service_action_authorizations SET status=$2,
                     expires_at=statement_timestamp()+make_interval(secs=>$3) WHERE id=$1")
            .bind(request)
            .bind(status)
            .bind(f64::from(seconds))
            .execute(pool)
            .await?;
        assert!(active::waiting(pool, true, &[], &[], false).await?.approvals);
    }
    Ok(())
}

async fn pending_transports(
    pool: &PgPool,
    user: i32,
    agent: i32,
) -> Result<(), Box<dyn std::error::Error>> {
    // Eight sends are in progress. Both admitted reservations behind
    // them reach their renewal deadline before any slot becomes free.
    const IN_FLIGHT: usize = 8;
    let mut ids = (0..IN_FLIGHT + 2)
        .map(|_| Uuid::new_v4())
        .collect::<Vec<_>>();
    sqlx::query(
        "WITH jobs AS (
           INSERT INTO public.work
               (id,label,status,ai,cost,agent_id,requester_user_id,attempt_count,lease_owner,
                lease_token,lease_expires_at)
           SELECT id,'Synthetic pending transport','EXEC',false,0,$2,$3,2,$4,
                  gen_random_uuid(),clock_timestamp()+interval '15 seconds'
           FROM unnest($1::uuid[]) AS id RETURNING id,lease_token
         )
         INSERT INTO public.work_attempts
             (id,work_id,attempt_number,phase,status,worker_id,lease_token,data)
         SELECT gen_random_uuid(),id,2,'DISPATCH','CLAIMED',$4,lease_token,
                jsonb_build_object('native_external','{}'::jsonb) ||
                CASE WHEN id=ANY($5::uuid[]) THEN jsonb_build_object('external_sent',true)
                     ELSE '{}'::jsonb END FROM jobs",
    )
    .bind(&ids)
    .bind(agent)
    .bind(user)
    .bind(NATIVE_OWNER)
    .bind(&ids[..IN_FLIGHT])
    .execute(pool)
    .await?;
    let pending = active::owned_work_items(pool).await?.into_iter()
        .filter(|row| ids.contains(&row.id))
        .collect::<Vec<_>>();
    assert_eq!(pending.len(), 2);
    assert!(pending.iter().all(|row| row.external && row.urgent && !row.retired));
    let mut reader = pool.begin().await?;
    sqlx::query("SELECT id FROM public.work WHERE id=$1 FOR SHARE")
        .bind(pending[0].id).execute(&mut *reader).await?;
    assert_eq!(tokio::time::timeout(
        Duration::from_secs(3), active::renew_pending(pool, &pending),
    ).await??, 1);
    reader.rollback().await?;
    // Competing schedulers cannot repeat a heartbeat or alter the durable send fence.
    let (first, second) = tokio::try_join!(
        active::renew_pending(pool, &pending),
        active::renew_pending(pool, &pending),
    )?;
    assert_eq!(first + second, 1);
    let renewed = sqlx::query_scalar::<_, i64>(
        "SELECT count(*) FROM public.work w JOIN public.work_attempts a ON a.work_id=w.id
         WHERE w.id=ANY($1) AND w.lease_expires_at>clock_timestamp()+interval '20 seconds'
           AND NOT a.data ? 'external_sent' AND a.lease_token=w.lease_token",
    ).bind(&ids).fetch_one(pool).await?;
    assert_eq!(renewed, 2);
    // A stale discovery must not extend an expired lease or take over
    // the heartbeat of another worker that has committed its send.
    sqlx::query(
        "UPDATE public.work SET lease_expires_at=clock_timestamp()+
         CASE WHEN id=$1 THEN interval '-1 second' ELSE interval '10 seconds' END
         WHERE id IN ($1,$2)",
    ).bind(pending[0].id).bind(pending[1].id).execute(pool).await?;
    sqlx::query("UPDATE public.work_attempts SET data=data||jsonb_build_object('external_sent',true)
                 WHERE work_id=$1").bind(pending[1].id).execute(pool).await?;
    assert_eq!(active::renew_pending(pool, &pending).await?, 0);

    // Process waits release their execution slot while retaining the
    // parent lease. Live parents must never hide an expired transport.
    let parked: Vec<Uuid> = sqlx::query_scalar(
        "WITH parents AS (
           INSERT INTO public.work
               (id,label,status,ai,cost,agent_id,requester_user_id,attempt_count,
                lease_owner,lease_token,lease_expires_at)
           SELECT gen_random_uuid(),'Synthetic process wait','EXEC',false,0,$1,$2,1,
                  $3,gen_random_uuid(),clock_timestamp()+interval '10 minutes'
           FROM generate_series(1,101) RETURNING id,lease_token
         )
         INSERT INTO public.work_attempts
             (id,work_id,attempt_number,phase,status,worker_id,lease_token,data)
         SELECT gen_random_uuid(),id,1,'EXEC','CLAIMED',$3,lease_token,
                jsonb_build_object('native_text',jsonb_build_object('inference_id',gen_random_uuid()),
                                   'native_process_wait',gen_random_uuid())
         FROM parents RETURNING work_id",
    )
    .bind(agent)
    .bind(user)
    .bind(NATIVE_OWNER)
    .fetch_all(pool)
    .await?;
    let snapshot = active::owned_work_items(pool).await?;
    assert_eq!(snapshot.iter().filter(|row| parked.contains(&row.id)).count(), 101);
    assert!(snapshot.iter().any(|row| row.id == pending[0].id
        && row.lease == pending[0].lease && row.expired && row.retired && row.urgent));
    ids.extend(parked);
    sqlx::query("DELETE FROM public.work_attempts WHERE work_id=ANY($1)")
        .bind(&ids).execute(pool).await?;
    sqlx::query("DELETE FROM public.work WHERE id=ANY($1)").bind(&ids).execute(pool).await?;
    Ok(())
}

async fn seed_dispatch(
    tx: &mut Tx<'_>,
    store: &InferenceStore,
    user: i32,
    agent: i32,
) -> Result<(NativeRun, InferenceRequest), Box<dyn std::error::Error>> {
    let (run, request) = dispatch_fixture(agent);
    sqlx::query(
        "INSERT INTO public.work (id,label,ai,cost,agent_id,requester_user_id,lease_owner)
         VALUES ($1,'Synthetic Work dispatch',false,$4,$2,$3,$5)",
    )
    .bind(run.claim.work_id)
    .bind(agent)
    .bind(user)
    .bind(run.base_cost)
    .bind(NATIVE_OWNER)
    .execute(&mut **tx)
    .await?;
    let lease = Uuid::new_v4();
    persist_dispatch_attempt(tx, &run, lease, user, None)
        .await
        .expect("synthetic CREATE lease");
    execution::submit_dispatch_in(store, tx, run.inference_id, &request, &run.claim, lease,
        &run.dispatch.as_ref().unwrap().executor, None)
        .await?;
    Ok((run, request))
}

async fn seed_turn(
    tx: &mut Tx<'_>,
    store: &InferenceStore,
    user: i32,
    agent: i32,
) -> Result<(NativeRun, Uuid, InferenceRequest), Box<dyn std::error::Error>> {
    let run = NativeRun {
        inference_id: Uuid::new_v4(),
        claim: WorkClaim {
            work_id: Uuid::new_v4(),
            attempt_id: Uuid::new_v4(),
            run_id: Uuid::new_v4(),
            agent_id: agent,
            model_id: 17,
            model_code: "synthetic-anthropic".into(),
            reasoning_effort: None,
            executor_profile_effort: Some("standard".into()),
            request_limit: Some(5),
            driver: WorkDriver::ClaudeEmbedded,
        },
        base_cost: 0.25,
        dispatch: None,
    };
    let request = InferenceRequest {
        origin: run.claim.origin(),
        run_id: run.claim.run_id,
        llm_id: run.claim.model_id,
        purpose: "agent.exec".into(),
        prompt: "Synthetic draft".into(),
        system_prompt: String::new(),
        history: Vec::new(),
        parameters: ModelParameters::default(),
        output: Output::Text,
        deadline_seconds: None,
    };
    let lease = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.work (id,label,ai,cost,agent_id,requester_user_id)
         VALUES ($1,'Synthetic Work',false,$4,$2,$3)",
    )
    .bind(run.claim.work_id)
    .bind(agent)
    .bind(user)
    .bind(run.base_cost)
    .execute(&mut **tx)
    .await?;
    seed_legacy_claim(tx, &run, lease, user)
        .await
        .expect("synthetic Work lease");
    execution::reserve_operation(store, tx, run.inference_id, &request, &run.claim, lease)
        .await?;
    Ok((run, lease, request))
}
