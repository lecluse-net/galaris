use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{
    Json, Router, extract::State, http::header::CONTENT_TYPE, response::IntoResponse, routing::post,
};
use jsonwebtoken::{EncodingKey, Header, encode};
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;

use crate::{
    app::{
        inference::contracts::{AIResult, InferenceError, ModelParameters},
        inference::{
            store::{CallAccounting, CallAdmission, InferenceAuthority},
            worker,
        },
        orchestration::work::{execution, native_text},
    },
    core::{
        database,
        http::AppState,
        crypto::Encryption, params,
        settings::Settings,
    },
};

use super::*;

type TestResult<T> = Result<T, Box<dyn std::error::Error>>;

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_work_native_plan_publishes_all_leaves_once_under_its_planning_lease()
-> TestResult<()> {
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let store = InferenceStore::new(pool.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let upstream_url = format!("http://{}/v1", listener.local_addr()?);
    let calls = Arc::new(Mutex::new(Vec::new()));
    let upstream = Router::new()
        .route("/v1/chat/completions", post(mock_leaf))
        .with_state(calls.clone());
    let upstream_work = tokio::spawn(async move { axum::serve(listener, upstream).await });
    let fixture = Uuid::new_v4().simple();
    let mut tx = pool.begin().await?;
    let requester: i32 = sqlx::query_scalar(
        "INSERT INTO public.users (email,hashed_password,is_active)
         VALUES ($1,'synthetic',true) RETURNING id",
    )
    .bind(format!("work-plan-{fixture}@example.invalid"))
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
    .bind(format!("work-plan-{fixture}"))
    .bind(requester)
    .bind(title)
    .fetch_one(&mut *tx)
    .await?;
    let provider_name = format!("work-plan-{fixture}");
    let provider: i32 = sqlx::query_scalar(
        "INSERT INTO public.llm_providers (name,base_url,max_concurrent_calls)
         VALUES ($1,$2,1) RETURNING id",
    )
    .bind(&provider_name)
    .bind(upstream_url)
    .fetch_one(&mut *tx)
    .await?;
    let model_code = format!("work-plan-{fixture}");
    let model: i32 = sqlx::query_scalar(
        "INSERT INTO public.llms (llm_provider_id,code,llm_name,label,service_capabilities)
         VALUES ($1,$2,'synthetic-plan','Synthetic planning model','[\"chat\"]') RETURNING id",
    )
    .bind(provider)
    .bind(&model_code)
    .fetch_one(&mut *tx)
    .await?;
    let profile: i32 = sqlx::query_scalar(
        "INSERT INTO public.llm_profiles
           (code,label,created_at,updated_at,text_standard_llm_id,text_high_llm_id)
         VALUES($1,'Synthetic planning profile',now(),now(),$2,$2) RETURNING id",
    )
    .bind(format!("work-plan-{fixture}"))
    .bind(model)
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query("UPDATE public.agents SET profile_id=$2 WHERE id=$1")
        .bind(agent)
        .bind(profile)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    let planner = PlannerFixture {
        requester,
        agent,
        model,
        model_code: &model_code,
        provider,
        provider_name: &provider_name,
    };
    let (evidence, scope) = settle_planning_fixture(&pool, &store, &planner).await?;

    let mut tx = pool.begin().await?;
    let wrong = PlanningEvidence {
        run_id: Uuid::new_v4(),
        ..evidence
    };
    assert!(matches!(
        publish_in(&store, &mut tx, wrong).await,
        Err(PlanPublishError::Forbidden)
    ));
    sqlx::query("UPDATE public.work SET lease_expires_at=clock_timestamp() WHERE id=$1")
        .bind(evidence.work_id)
        .execute(&mut *tx)
        .await?;
    assert!(matches!(
        publish_in(&store, &mut tx, evidence).await,
        Err(PlanPublishError::Forbidden)
    ));
    tx.rollback().await?;

    let mut tx = pool.begin().await?;
    sqlx::query(
        "UPDATE public.work SET data=jsonb_set(data,'{execution_scope,revision}','2')
         WHERE id=$1",
    )
    .bind(evidence.work_id)
    .execute(&mut *tx)
    .await?;
    assert!(matches!(
        publish_in(&store, &mut tx, evidence).await,
        Err(PlanPublishError::Forbidden)
    ));
    tx.rollback().await?;

    let mut tx = pool.begin().await?;
    sqlx::query("UPDATE public.work SET cancel_requested=true WHERE id=$1")
        .bind(evidence.work_id)
        .execute(&mut *tx)
        .await?;
    assert!(matches!(
        publish_in(&store, &mut tx, evidence).await,
        Err(PlanPublishError::Forbidden)
    ));
    tx.rollback().await?;

    let mut tx = pool.begin().await?;
    sqlx::raw_sql(
        "CREATE FUNCTION pg_temp.reject_second_planned_leaf() RETURNS trigger LANGUAGE plpgsql
         AS $$ BEGIN
           IF NEW.parent_id IS NOT NULL AND NEW.data->>'plan_step'='1' THEN
               RAISE EXCEPTION 'synthetic second leaf insert failure';
           END IF;
           RETURN NEW;
         END $$;
         CREATE TRIGGER reject_second_planned_leaf BEFORE INSERT ON public.work
           FOR EACH ROW EXECUTE FUNCTION pg_temp.reject_second_planned_leaf();",
    )
    .execute(&mut *tx)
    .await?;
    assert!(matches!(
        publish_in(&store, &mut tx, evidence).await,
        Err(PlanPublishError::Database(sqlx::Error::Database(error))) if error.code().as_deref()==Some("P0001")
    ));
    assert!(children(&mut tx, evidence.work_id).await?.is_empty());
    let rejected: (Option<Value>, f64, Option<Uuid>, String) = sqlx::query_as(
        "SELECT t.plan,t.cost,t.lease_token,a.status FROM public.work t
         JOIN public.work_attempts a ON a.work_id=t.id WHERE t.id=$1",
    )
    .bind(evidence.work_id)
    .fetch_one(&mut *tx)
    .await?;
    assert_eq!(
        rejected,
        (None, 0.25, Some(evidence.lease_token), "CLAIMED".into())
    );
    tx.rollback().await?;

    let publish = || async {
        let mut tx = pool.begin().await.expect("begin plan publication");
        let children = publish_in(&store, &mut tx, evidence)
            .await
            .expect("publish or replay");
        tx.commit().await.expect("commit plan publication");
        children
    };
    let (first, replay) = tokio::join!(publish(), publish());
    assert_eq!(first, replay);
    assert_eq!(first.len(), 2);
    let parent: (String, bool, f64, i32, bool, Value, Value, String, f64) = sqlx::query_as(
        "SELECT t.status::text,t.paused,t.cost,t.revision,
                t.lease_token IS NULL AND t.lease_expires_at IS NULL,
                t.plan,t.data,a.status,a.cost
         FROM public.work t JOIN public.work_attempts a ON a.work_id=t.id WHERE t.id=$1",
    )
    .bind(evidence.work_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(parent.0, "PLAN");
    assert!(parent.1 && parent.4);
    assert!((parent.2 - 0.27).abs() < 1e-9);
    assert_eq!(parent.3, 2);
    assert_eq!(parent.5["cursor"], 0);
    assert_eq!(parent.5["steps"][0]["objective"], "o1");
    assert_eq!(parent.5["steps"][1]["objective"], "o2");
    assert_eq!(parent.6["pause_reasons"], json!([HOLD]));
    assert_eq!(parent.6["result_contract"], text_result_contract());
    assert!(parent.6.get("_agent_run_identity").is_none());
    assert_eq!(parent.7, "SUCCESS");
    assert_eq!(parent.8, 0.02);

    let leaves: Vec<(Uuid, String, Value, i32, i32, bool)> = sqlx::query_as(
        "SELECT id,objective,data,agent_id,requester_user_id,
                paused AND status='DISPATCH' AND lease_owner=$2 AND lease_token IS NULL
         FROM public.work WHERE parent_id=$1 ORDER BY data->'plan_step'",
    )
    .bind(evidence.work_id)
    .bind(WORKER)
    .fetch_all(&pool)
    .await?;
    assert_eq!(leaves.iter().map(|leaf| leaf.0).collect::<Vec<_>>(), first);
    for (index, (_, objective, data, leaf_agent, leaf_requester, held)) in leaves.iter().enumerate()
    {
        assert_eq!(objective, &format!("<p>o{}</p>", index + 1));
        assert_eq!(data["plan_step"], index);
        assert_eq!(data["plan_depth"], 1);
        assert_eq!(data["pause_reasons"], json!(["plan"]));
        assert_eq!(data["execution_scope"], scope);
        assert_eq!(
            (*leaf_agent, *leaf_requester, *held),
            (agent, requester, true)
        );
    }
    // A coordinator is not a plan step. Its existence cannot change the
    // immutable plan even while the assigned Process is still outstanding.
    let mut tx = pool.begin().await?;
    for parent in [evidence.work_id, first[0]] {
        let run = Uuid::new_v4();
        let child = super::super::dispatch_process_wait(&mut tx, parent, agent, run, "Probe", None)
            .await
            .unwrap();
        assert_eq!(children(&mut tx, evidence.work_id).await?, first);
        assert!(super::super::process_origin::plan_waiting(&mut tx, evidence.work_id).await?);
        super::super::resolve_process_await(
            &mut tx,
            super::super::ProcessResult {
                child,
                run,
                label: "Probe".into(),
                status: "success".into(),
                output: Some(json!({"ok":true})),
                error: None,
            },
        )
        .await?;
        assert!(!super::super::process_origin::plan_waiting(&mut tx, evidence.work_id).await?);
        assert_eq!(publish_in(&store, &mut tx, evidence).await.unwrap(), first);
    }
    tx.rollback().await?;

    let ledger: (i64, String, Uuid, Uuid) = sqlx::query_as(
        "SELECT count(*),purpose,work_attempt_id,agent_run_id FROM public.llm_calls
         WHERE work_id=$1 GROUP BY purpose,work_attempt_id,agent_run_id",
    )
    .bind(evidence.work_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        ledger,
        (1, PURPOSE.into(), evidence.attempt_id, evidence.run_id)
    );
    let revoked = reserve_revoked_fixture(&pool, &store, &planner).await?;
    execute_first_leaf(&pool, &store, evidence, &first, revoked, &calls).await?;
    check_sequence_resume(&pool, &store, evidence, &first).await?;
    set_fixture_text_rates(&pool, model, 10000.0, 2000.0).await?;
    let (single, _) = settle_planning_fixture_with_leaves(&pool, &store, &planner, 1).await?;
    let stage = advance::tests::check_synthesis_reservation(&pool, &store, single).await?;
    finish::tests::check_synthesis_completion(&pool, &store, &stage, InferenceState::Completed)
        .await?;
    set_fixture_text_rates(&pool, model, 0.01, 0.002).await?;
    let (single, _) = settle_planning_fixture_with_leaves(&pool, &store, &planner, 1).await?;
    let stage = advance::tests::settled_stage(&pool, &store, single).await?;
    assert!((stage.leaf_cost - 0.000000076).abs() < 1e-16);
    finish::tests::check_preflight_fallback(&pool, &store, &stage).await?;
    set_fixture_text_rates(&pool, model, 10000.0, 2000.0).await?;
    let (interrupted_leaf, _) =
        settle_planning_fixture_with_leaves(&pool, &store, &planner, 1).await?;
    advance::tests::check_interrupted_leaf(&pool, &store, interrupted_leaf).await?;
    for expected in [InferenceState::Failed, InferenceState::Interrupted] {
        let (single, _) = settle_planning_fixture_with_leaves(&pool, &store, &planner, 1).await?;
        let stage = advance::tests::settled_stage(&pool, &store, single).await?;
        finish::tests::check_synthesis_completion(&pool, &store, &stage, expected).await?;
    }
    upstream_work.abort();
    Ok(())
}

async fn check_sequence_resume(
    pool: &PgPool,
    store: &InferenceStore,
    evidence: PlanningEvidence,
    ids: &[Uuid],
) -> TestResult<()> {
    let advance_once = || async {
        let mut tx = pool.begin().await.expect("begin cursor advance");
        let parked = progress::verified_parked_in(store, &mut tx, evidence)
            .await
            .expect("exact archived prefix");
        let changed = progress::advance_in(store, &mut tx, &parked)
            .await
            .expect("advance current leaf only");
        tx.commit().await.expect("commit cursor");
        changed
    };
    let (a, b) = tokio::join!(advance_once(), advance_once());
    assert_ne!(a, b, "only one contender can advance on the first receipt");
    let between: (i32, i64, f64) = sqlx::query_as(
        "SELECT (plan->>'cursor')::integer,
                (SELECT count(*) FROM public.work_attempts WHERE work_id=$2),cost
         FROM public.work WHERE id=$1",
    )
    .bind(evidence.work_id)
    .bind(ids[1])
    .fetch_one(pool)
    .await?;
    assert_eq!(between, (1, 0, 0.27));

    let mut tx = pool.begin().await?;
    workflow::tests::check_terminal_suffix_after_purge(&mut tx, evidence.work_id, ids[0], ids[1])
        .await?;
    tx.rollback().await?;

    let reserve = || async {
        let mut tx = pool.begin().await.expect("begin next leaf");
        let id = activate::reserve_current_in(store, &mut tx, evidence, None)
            .await
            .expect("reserve exact next leaf");
        tx.commit().await.expect("commit next leaf");
        id
    };
    let (second, replay) = tokio::join!(reserve(), reserve());
    assert_eq!(
        replay, second,
        "restart may reuse only the exact queued inference"
    );
    let stored: (Value, Value) =
        sqlx::query_as("SELECT request,authority FROM public.llm_inferences WHERE id=$1")
            .bind(second)
            .fetch_one(pool)
            .await?;
    let request = crate::app::inference::store::hydrate_input(second, stored.0).await?;
    let request = InferenceRequest::deserialize(&request)?;
    let authority = InferenceAuthority::deserialize(&stored.1)?;
    let mut tx = pool.begin().await?;
    assert_eq!(
        execution::authorize_call(&mut tx, second, &request, &authority)
            .await
            .expect("authorize the current second leaf")
            .work_id,
        ids[1],
    );
    tx.rollback().await?;

    let mut tx = pool.begin().await?;
    sqlx::query("UPDATE public.work_attempts SET data=data-'native_plan_progress' WHERE id=$1")
        .bind(evidence.attempt_id)
        .execute(&mut *tx)
        .await?;
    assert!(matches!(
        execution::authorize_call(&mut tx, second, &request, &authority).await,
        Err(InferenceError::Forbidden)
    ));
    tx.rollback().await?;

    let shutdown = CancellationToken::new();
    let worker_handle = tokio::spawn(native_text::serve(pool.clone(), None, shutdown.clone()));
    let worker = tokio::spawn(worker::serve(pool.clone(), None, shutdown.clone()));
    let completed = tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            if sqlx::query_scalar::<_, bool>(
                "SELECT status='SUCCESS' AND lease_token IS NULL FROM public.work WHERE id=$1",
            )
            .bind(ids[1])
            .fetch_one(pool)
            .await?
            {
                return Ok::<(), sqlx::Error>(());
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await;
    shutdown.cancel();
    worker_handle.await?;
    worker.await?;
    completed??;
    assert!(advance_once().await);

    let settle = || async {
        let mut tx = pool.begin().await.expect("begin synthesis reservation");
        let stage = advance::reserve_synthesis_in(store, &mut tx, evidence)
            .await
            .expect("stage with all canonical receipts")
            .expect("two completed leaves");
        tx.commit().await.expect("commit synthesis reservation");
        stage
    };
    let (reserved, replay) = tokio::join!(settle(), settle());
    assert_eq!(reserved, replay);
    assert_eq!(reserved.child_ids(), ids);
    assert!(reserved.aggregate.starts_with("### Step 1\n"));
    assert!(reserved.aggregate.contains("\n\n### Step 2\n"));
    let counts: Vec<i64> = sqlx::query_scalar(
        "SELECT count(*) FROM public.llm_calls
         WHERE work_id=ANY($1) AND purpose='agent.exec' GROUP BY work_id",
    )
    .bind(ids)
    .fetch_all(pool)
    .await?;
    assert_eq!(counts, vec![1, 1]);
    Ok(())
}

async fn set_fixture_text_rates(
    pool: &PgPool,
    model: i32,
    input: f64,
    output: f64,
) -> TestResult<()> {
    sqlx::query(
        "UPDATE public.llms SET cost_per_input_token=$2,cost_per_output_token=$3 WHERE id=$1",
    )
    .bind(model)
    .bind(input)
    .bind(output)
    .execute(pool)
    .await?;
    Ok(())
}

struct PlannerFixture<'a> {
    requester: i32,
    agent: i32,
    model: i32,
    model_code: &'a str,
    provider: i32,
    provider_name: &'a str,
}

async fn settle_planning_fixture(
    pool: &PgPool,
    store: &InferenceStore,
    fixture: &PlannerFixture<'_>,
) -> TestResult<(PlanningEvidence, Value)> {
    settle_planning_fixture_with_leaves(pool, store, fixture, 2).await
}

async fn settle_planning_fixture_with_leaves(
    pool: &PgPool,
    store: &InferenceStore,
    fixture: &PlannerFixture<'_>,
    leaf_count: usize,
) -> TestResult<(PlanningEvidence, Value)> {
    let PlannerFixture {
        requester,
        agent,
        model,
        model_code,
        provider,
        provider_name,
    } = *fixture;
    let mut tx = pool.begin().await?;
    let evidence = PlanningEvidence {
        work_id: Uuid::new_v4(),
        attempt_id: Uuid::new_v4(),
        run_id: Uuid::new_v4(),
        lease_token: Uuid::new_v4(),
        inference_id: Uuid::new_v4(),
    };
    let scope = json!({
        "schema_version":"galaris.execution-scope/v1",
        "revision":1,
        "source_work_id":evidence.work_id,
        "delivery_owner_work_id":evidence.work_id,
        "grants":[],
        "requirements":[{
            "key":"demand", "instruction":"Synthetic demand",
            "source_reference":format!("galaris://work/{}", evidence.work_id),
        }],
    });
    let identity = json!({
        "schema_version":"galaris.agent-run-identity/v1",
        "work_id":evidence.work_id,
        "attempt_id":evidence.attempt_id,
        "request_run_id":evidence.run_id,
        "planning_inference_id":evidence.inference_id,
        "work_step":"planning",
        "driver_code":"internal",
        "model_id":model,
        "model_code":model_code,
        "executor_profile_effort":"high",
        "reasoning_effort":null,
        "request_limit":REQUEST_LIMIT,
        "planning_limits":{"max_depth":3,"max_leaves":200},
        "planning_result_contract":text_result_contract(),
        "execution_scope":scope,
    });
    sqlx::query(
        "INSERT INTO public.work
           (id,label,objective,objective_media_type,status,effort,ai,cost,agent_id,requester_user_id,
            attempt_count,lease_owner,lease_token,lease_expires_at,data)
         VALUES ($1,'Synthetic Work','<p>Synthetic demand</p>','text/html','PLAN','high',false,0.25,
                 $2,$3,2,$4,$5,clock_timestamp()+interval '10 minutes',$6)",
    )
    .bind(evidence.work_id)
    .bind(agent)
    .bind(requester)
    .bind(WORKER)
    .bind(evidence.lease_token)
    .bind(json!({"language":"en","execution_scope":scope,"_agent_run_identity":identity}))
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO public.work_attempts
           (id,work_id,attempt_number,phase,status,worker_id,lease_token,data)
         VALUES ($1,$2,2,'PLAN','CLAIMED',$3,$4,$5)",
    )
    .bind(evidence.attempt_id)
    .bind(evidence.work_id)
    .bind(WORKER)
    .bind(evidence.lease_token)
    .bind(json!({"agent_run":identity}))
    .execute(&mut *tx)
    .await?;
    let claim = WorkClaim {
        work_id: evidence.work_id,
        attempt_id: evidence.attempt_id,
        run_id: evidence.run_id,
        agent_id: agent,
        model_id: model,
        model_code: model_code.to_owned(),
        reasoning_effort: None,
        executor_profile_effort: Some("high".into()),
        request_limit: Some(REQUEST_LIMIT),
        driver: WorkDriver::Internal,
    };
    let request = InferenceRequest {
        origin: claim.origin(),
        run_id: evidence.run_id,
        llm_id: model,
        prompt: "Plan the synthetic demand.".into(),
        system_prompt: String::new(),
        history: Vec::new(),
        parameters: ModelParameters {
            temperature: Some(0.0),
            ..ModelParameters::default()
        },
        output: Output::ToolJson {
            name: "final_result".into(),
            schema: plan_schema().clone(),
        },
        purpose: PURPOSE.into(),
        deadline_seconds: None,
    };
    let mut frozen = serde_json::to_value(&request)?;
    frozen["agent_id"] = json!(agent);
    frozen["api_request"] = json!({"request_limit":REQUEST_LIMIT,"output_retries":OUTPUT_RETRIES});
    let authority = InferenceAuthority {
        requester_user_id: Some(requester),
        source_kind: Some("work".into()),
        source_id: Some(evidence.work_id.to_string()),
        origin_claim: Some(json!({
            "inference_id": evidence.inference_id, "lease_token": evidence.lease_token,
            "claim":claim,"step":"planning",
        })),
        ..InferenceAuthority::default()
    };
    store
        .create_in(&mut tx, evidence.inference_id, &frozen, &authority, false)
        .await?;
    tx.commit().await?;

    let lease = store
        .claim(evidence.inference_id)
        .await?
        .expect("planning inference")
        .lease;
    let call = store
        .start_call(
            &lease,
            &CallAdmission {
                llm_id: model,
                provider_id: provider,
                priority: 2,
                provider_name,
                provider_code: None,
                model: "synthetic-plan",
                run_id: evidence.run_id,
                work_id: Some(evidence.work_id),
                work_attempt_id: Some(evidence.attempt_id),
                agent_id: Some(agent),
                conversation_round_id: None,
                deep_session_id: None,
                deep_submission_id: None,
                purpose: PURPOSE,
                codex: None,
            },
        )
        .await?;
    let mut result = AIResult::new(&request);
    let steps = [
        json!({"label":"Step 1","objective":"o1","requirement_ids":["demand"],"effort":"standard",
                "tools":[],"steps":[],"item_count":1,"item_work":"substantial","collection":null}),
        json!({"label":"Step 2","objective":"o2","requirement_ids":["demand"],"effort":"standard",
                "tools":[],"steps":[],"item_count":1,"item_work":"substantial","collection":null}),
    ];
    result.structured_output = Some(json!({"steps": &steps[..leaf_count]}));
    assert_eq!(
        store
            .settle_call(
                &lease,
                call,
                &result,
                CallAccounting {
                    cost: 0.02,
                    inference_cost: 0.02,
                    ..CallAccounting::default()
                },
                false
            )
            .await?,
        InferenceState::Completed,
    );
    Ok((evidence, scope))
}

async fn reserve_revoked_fixture(
    pool: &PgPool,
    store: &InferenceStore,
    fixture: &PlannerFixture<'_>,
) -> TestResult<(Uuid, Uuid, Uuid)> {
    let (evidence, _) = settle_planning_fixture(pool, store, fixture).await?;
    let mut tx = pool.begin().await?;
    let children = publish_in(store, &mut tx, evidence)
        .await
        .expect("publish revocation fixture");
    let inference = activate::reserve_first_in(store, &mut tx, evidence, None)
        .await
        .expect("reserve a first leaf while its parent is current");
    sqlx::query(
        "UPDATE public.work SET status='ERROR',paused=false,revision=revision+1,
             last_error='Synthetic operator stop',feedback='Synthetic operator stop',
             data=data-'pause_reasons' WHERE id=$1",
    )
    .bind(evidence.work_id)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "UPDATE public.work_attempts SET data=data||'{\"native_plan_workflow\":true}'::jsonb
         WHERE id=$1",
    )
    .bind(evidence.attempt_id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok((children[0], inference, children[1]))
}

async fn execute_first_leaf(
    pool: &PgPool,
    store: &InferenceStore,
    evidence: PlanningEvidence,
    children: &[Uuid],
    revoked: (Uuid, Uuid, Uuid),
    calls: &Arc<Mutex<Vec<Value>>>,
) -> TestResult<()> {
    let reserve = || async {
        let mut tx = pool.begin().await.expect("begin first-leaf reservation");
        let inference = activate::reserve_first_in(store, &mut tx, evidence, None)
            .await
            .expect("reserve or replay the same first leaf");
        tx.commit().await.expect("commit first-leaf reservation");
        inference
    };
    let (inference_id, duplicate) = tokio::join!(reserve(), reserve());
    assert_eq!(inference_id, duplicate);
    let snapshot = store.read(inference_id).await?;
    assert_eq!(snapshot.status, InferenceState::Queued);
    let request = InferenceRequest::deserialize(&snapshot.request)?;
    let raw: Value = sqlx::query_scalar("SELECT authority FROM public.llm_inferences WHERE id=$1")
        .bind(inference_id)
        .fetch_one(pool)
        .await?;
    let authority = InferenceAuthority::deserialize(raw)?;
    let (status, attempts, context): (String, i32, Value) =
        sqlx::query_as("SELECT status::text,attempt_count,data FROM public.work WHERE id=$1")
            .bind(children[0])
            .fetch_one(pool)
            .await?;
    assert_eq!((status.as_str(), attempts), ("EXEC", 1));
    assert_eq!(context["plan_path"], json!([0]));
    assert!(context.get("pause_reasons").is_none());
    let expected_context = context["plan_context"]
        .as_str()
        .expect("plan context supplied");
    assert!(expected_context.contains("Number: 1\nLabel: Step 1\nObjective: o1"));
    assert!(request.system_prompt.contains(expected_context));
    assert_eq!(request.prompt, "o1");
    let retained_proof: Value = sqlx::query_scalar(
        "SELECT data->'native_plan_parent' FROM public.work_attempts WHERE work_id=$1",
    )
    .bind(children[0])
    .fetch_one(pool)
    .await?;
    assert_eq!(retained_proof["lease_token"], json!(evidence.lease_token));
    assert_work_full_without_parent_receipt(
        pool,
        children[0],
        authority.requester_user_id.expect("requester"),
        evidence.lease_token,
    )
    .await?;

    let mut tx = pool.begin().await?;
    let active = execution::authorize_call(&mut tx, inference_id, &request, &authority)
        .await
        .expect("the exact parent and first leaf authorize provider use");
    assert_eq!(active.work_id, children[0]);
    tx.rollback().await?;

    let mut tx = pool.begin().await?;
    let wrong = PlanningEvidence {
        attempt_id: Uuid::new_v4(),
        ..evidence
    };
    assert!(matches!(
        activate::reserve_first_in(store, &mut tx, wrong, None).await,
        Err(PlanPublishError::Forbidden)
    ));
    sqlx::query("UPDATE public.work SET revision=revision+1 WHERE id=$1")
        .bind(evidence.work_id)
        .execute(&mut *tx)
        .await?;
    assert!(matches!(
        activate::reserve_first_in(store, &mut tx, evidence, None).await,
        Err(PlanPublishError::Conflict)
    ));
    assert!(matches!(
        execution::authorize_call(&mut tx, inference_id, &request, &authority).await,
        Err(InferenceError::Forbidden)
    ));
    tx.rollback().await?;

    let mut tx = pool.begin().await?;
    sqlx::query("UPDATE public.work SET cancel_requested=true WHERE id=$1")
        .bind(evidence.work_id)
        .execute(&mut *tx)
        .await?;
    assert!(matches!(
        activate::reserve_first_in(store, &mut tx, evidence, None).await,
        Err(PlanPublishError::Forbidden)
    ));
    assert!(matches!(
        execution::authorize_call(&mut tx, inference_id, &request, &authority).await,
        Err(InferenceError::Forbidden)
    ));
    tx.rollback().await?;
    assert!(calls.lock().unwrap().is_empty());

    let shutdown = CancellationToken::new();
    let work_worker = tokio::spawn(native_text::serve(pool.clone(), None, shutdown.clone()));
    let inference_worker = tokio::spawn(worker::serve(pool.clone(), None, shutdown.clone()));
    let completed = tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            let state: (String, Option<Uuid>, Option<Value>, Option<String>) = sqlx::query_as(
                "SELECT status::text,lease_token,execution_result,lease_owner
                 FROM public.work WHERE id=$1",
            )
            .bind(children[0])
            .fetch_one(pool)
            .await?;
            let revoked_settled: bool = sqlx::query_scalar(
                "SELECT t.status='ERROR' AND t.lease_token IS NULL AND t.lease_owner=$3
                     AND i.status IN ('failed','stopped') AND suffix.status='ERROR' AND NOT suffix.paused
                     AND suffix.attempt_count=0 AND suffix.data->'plan_skipped'='true'::jsonb
                     AND suffix.execution_result->>'result'='Synthetic operator stop'
                 FROM public.work t JOIN public.llm_inferences i ON i.id=$2
                 JOIN public.work suffix ON suffix.id=$4 AND suffix.parent_id=t.parent_id
                 WHERE t.id=$1",
            )
            .bind(revoked.0)
            .bind(revoked.1)
            .bind(WORKER)
            .bind(revoked.2)
            .fetch_one(pool)
            .await?;
            if matches!(state.0.as_str(), "SUCCESS" | "ERROR")
                && state.1.is_none()
                && revoked_settled
            {
                return Ok::<_, sqlx::Error>(state);
            }
            tokio::time::sleep(Duration::from_millis(75)).await;
        }
    })
    .await;
    shutdown.cancel();
    work_worker.await?;
    inference_worker.await?;
    let completed = completed??;
    assert_eq!(completed.0, "SUCCESS", "{completed:?}");
    assert_eq!(
        completed.2.expect("terminal execution result")["result"],
        "Synthetic first leaf"
    );
    assert_eq!(completed.3.as_deref(), Some(WORKER));
    let parked: (String, bool, i32, bool) = sqlx::query_as(
        "SELECT root.status::text,root.paused,(root.plan->>'cursor')::integer,
                leaf.paused AND leaf.status='DISPATCH' AND leaf.attempt_count=0
         FROM public.work root JOIN public.work leaf ON leaf.parent_id=root.id
         WHERE root.id=$1 AND leaf.id=$2",
    )
    .bind(evidence.work_id)
    .bind(children[1])
    .fetch_one(pool)
    .await?;
    assert_eq!(parked, ("PLAN".into(), true, 0, true));
    {
        let requests = calls.lock().unwrap();
        assert_eq!(requests.len(), 1);
        let wire = &requests[0];
        assert_eq!(wire["temperature"], 0.0);
        assert!(wire["tools"].is_null() || wire["tools"] == json!([]));
        let messages = wire["messages"].as_array().expect("model request messages");
        assert!(
            messages.iter().any(|message| {
                message["role"] == "system"
                    && message["content"][0]["text"]
                        .as_str()
                        .is_some_and(|content| content.contains(expected_context))
            }),
            "{wire:?}"
        );
        assert_eq!(messages.last().unwrap()["content"], "o1");
    }
    let physical: (i64, String) = sqlx::query_as(
        "SELECT count(*),purpose FROM public.llm_calls WHERE work_id=$1 GROUP BY purpose",
    )
    .bind(children[0])
    .fetch_one(pool)
    .await?;
    assert_eq!(physical, (1, "agent.exec".into()));
    assert!(store.read(revoked.1).await?.attempts[0].call_ids.is_empty());
    Ok(())
}

async fn assert_work_full_without_parent_receipt(
    pool: &PgPool,
    child: Uuid,
    requester: i32,
    parent_lease_token: Uuid,
) -> TestResult<()> {
    let email: String = sqlx::query_scalar("SELECT email FROM public.users WHERE id=$1")
        .bind(requester)
        .fetch_one(pool)
        .await?;
    let role: i32 = sqlx::query_scalar("INSERT INTO public.roles(code) VALUES($1) RETURNING id")
        .bind(format!("plan-reader-{}", child.simple()))
        .fetch_one(pool)
        .await?;
    sqlx::query(
        "INSERT INTO public.role_privileges (role_id,privilege_id)
         SELECT $1,id FROM public.privileges WHERE code='WORK_ACCESS'",
    )
    .bind(role)
    .execute(pool)
    .await?;
    sqlx::query("INSERT INTO public.assignments (user_id,role_id,is_default) VALUES($1,$2,true)")
        .bind(requester)
        .bind(role)
        .execute(pool)
        .await?;
    let key = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".to_owned());
    let encryption = Arc::new(Encryption::from_master_key(Some(&key), false)?);
    let signing_key = params::auth_key(pool, &encryption).await?;
    let token = encode(
        &Header::default(),
        &json!({"sub":email,"user_id":requester,"role_id":role,
                "exp":Utc::now().timestamp()+120}),
        &EncodingKey::from_secret(signing_key.as_bytes()).expect("valid test signing key"),
    )?;
    let app = crate::app::orchestration::work::native_router::routes().with_state(AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: Some(encryption),
        shutdown: CancellationToken::new(),
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}/api/work/{child}/full", listener.local_addr()?);
    let server = tokio::spawn(async move { axum::serve(listener, app).await });
    let transport = crate::app::inference::transport::provider_transport()?;
    let response = transport
        .inner()
        .expect("local provider HTTP client")
        .get(url)
        .bearer_auth(token)
        .send()
        .await?;
    let status = response.status();
    let body = response.text().await?;
    server.abort();
    assert_eq!(status, 200, "{body}");
    let work: Value = serde_json::from_str(&body)?;
    assert_eq!(work["id"], json!(child));
    assert_eq!(work["status"], "EXEC");
    assert!(work["data"]["plan_context"].is_string());
    assert!(!body.contains("native_plan_parent"));
    assert!(!body.contains(&parent_lease_token.to_string()));
    Ok(())
}

async fn mock_leaf(
    State(calls): State<Arc<Mutex<Vec<Value>>>>,
    Json(request): Json<Value>,
) -> impl IntoResponse {
    let content = if request["messages"]
        .as_array()
        .and_then(|messages| messages.last())
        .and_then(|message| message["content"].as_str())
        .is_some_and(|prompt| prompt.contains("Step results:"))
    {
        "Synthesized final text"
    } else {
        "Synthetic first leaf"
    };
    calls.lock().unwrap().push(request);
    let text = json!({
        "id":"completion_fixture_plan_leaf","object":"chat.completion.chunk","created":1,
        "model":"synthetic-plan","choices":[{"index":0,"delta":{
            "role":"assistant","content":content
        },"finish_reason":null}]
    });
    let end = json!({
        "id":"completion_fixture_plan_leaf","object":"chat.completion.chunk","created":1,
        "model":"synthetic-plan","choices":[{"index":0,"delta":{},"finish_reason":"stop"}],
        "usage":{"prompt_tokens":7,"completion_tokens":3,"total_tokens":10}
    });
    (
        [(CONTENT_TYPE, "text/event-stream")],
        format!("data: {text}\n\ndata: {end}\n\ndata: [DONE]\n\n"),
    )
}
