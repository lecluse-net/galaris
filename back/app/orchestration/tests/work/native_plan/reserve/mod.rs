use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{
    Json, Router, extract::State, http::header::CONTENT_TYPE, response::IntoResponse, routing::post,
};
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;

use crate::{
    app::{
        inference::contracts::InferenceError,
        inference::{
            store::{InferenceAuthority, InferenceState},
            worker,
        },
        orchestration::work::native_plan::publish_in,
    },
    core::{database, settings::Settings},
};

use super::*;

type TestResult<T> = Result<T, Box<dyn std::error::Error>>;

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_work_forced_plan_needs_the_deterministic_dispatch_receipt() -> TestResult<()> {
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let store = InferenceStore::new(pool.clone());
    let (agent, requester, _) = seed_models(&pool, "http://127.0.0.1:9/v1").await?;
    let lease = seed_plan_lease(&pool, agent, requester, "Deterministic PLAN").await?;
    let mut tx = pool.begin().await?;
    sqlx::query(
        r#"UPDATE public.work SET forced_route='PLAN',cost=0,
           dispatch_result=dispatch_result || '{"decision_inference":null,"cost":0}'::jsonb
           WHERE id=$1"#,
    )
    .bind(lease.work_id)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        r#"UPDATE public.work_attempts SET data='{"native_plan_forced":true}'::jsonb
           WHERE work_id=$1 AND attempt_number=1"#,
    )
    .bind(lease.work_id)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        r#"UPDATE public.work_attempts SET data='{"native_plan_forced":true,"native_plan_workflow":true}'::jsonb
           WHERE id=$1"#,
    )
    .bind(lease.attempt_id)
    .execute(&mut *tx)
    .await?;
    for forged in [json!({"cost":0.01}), json!({"decision_inference":{}})] {
        let mut forged_tx = tx.begin().await?;
        sqlx::query("UPDATE public.work SET dispatch_result=dispatch_result||$2 WHERE id=$1")
            .bind(lease.work_id)
            .bind(&forged)
            .execute(&mut *forged_tx)
            .await?;
        assert!(matches!(
            reserve_planning_in(&store, &mut forged_tx, lease, None).await,
            Err(PlanPublishError::Forbidden)
        ));
        forged_tx.rollback().await?;
    }
    for marker in ["native_plan_forced", "native_plan_workflow"] {
        let mut forged_tx = tx.begin().await?;
        sqlx::query("UPDATE public.work_attempts SET data=data-$2::text WHERE id=$1")
            .bind(lease.attempt_id)
            .bind(marker)
            .execute(&mut *forged_tx)
            .await?;
        assert!(matches!(
            reserve_planning_in(&store, &mut forged_tx, lease, None).await,
            Err(PlanPublishError::Forbidden)
        ));
        forged_tx.rollback().await?;
    }
    let mut forged_tx = tx.begin().await?;
    sqlx::query(
        r#"UPDATE public.work_attempts SET data=data||'{"agent_run":{}}'::jsonb
           WHERE work_id=$1 AND attempt_number=1"#,
    )
    .bind(lease.work_id)
    .execute(&mut *forged_tx)
    .await?;
    assert!(matches!(
        reserve_planning_in(&store, &mut forged_tx, lease, None).await,
        Err(PlanPublishError::Forbidden)
    ));
    forged_tx.rollback().await?;
    let valid = reserve_planning_in(&store, &mut tx, lease, None)
        .await
        .expect("reserve the exact deterministic PLAN attempt");
    let (request, authority): (Value, Value) =
        sqlx::query_as("SELECT request,authority FROM public.llm_inferences WHERE id=$1")
            .bind(valid.inference_id)
            .fetch_one(&mut *tx)
            .await?;
    assert!(request.get("prompt").is_none());
    let request = crate::app::inference::store::hydrate_input(valid.inference_id, request).await?;
    let request = InferenceRequest::deserialize(&request)?;
    let authority = InferenceAuthority::deserialize(&authority)?;
    assert!(
        execution::authorize_call(&mut tx, valid.inference_id, &request, &authority)
            .await
            .is_ok()
    );
    sqlx::query("UPDATE public.work SET forced_effort='standard' WHERE id=$1")
        .bind(lease.work_id)
        .execute(&mut *tx)
        .await?;
    assert!(matches!(
        execution::authorize_call(&mut tx, valid.inference_id, &request, &authority).await,
        Err(InferenceError::Forbidden)
    ));
    tx.rollback().await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_work_planner_reserves_high_and_bounds_physical_output_corrections()
-> TestResult<()> {
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let store = InferenceStore::new(pool.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let requests = Arc::new(Mutex::new(Vec::new()));
    let router = Router::new()
        .route("/v1/chat/completions", post(planner_model))
        .with_state(requests.clone());
    let upstream = format!("http://{}/v1", listener.local_addr()?);
    let upstream_work = tokio::spawn(async move { axum::serve(listener, router).await });
    let (agent, requester, high_model) = seed_models(&pool, &upstream).await?;
    let recoverable = seed_plan_lease(&pool, agent, requester, "Recoverable").await?;
    let exhausted = seed_plan_lease(&pool, agent, requester, "Never valid").await?;
    let over_limit = seed_plan_lease(&pool, agent, requester, "Leaf cap correction").await?;

    let mut tx = pool.begin().await?;
    let wrong = PlanningLease {
        lease_token: Uuid::new_v4(),
        ..recoverable
    };
    assert!(matches!(
        reserve_planning_in(&store, &mut tx, wrong, None).await,
        Err(PlanPublishError::Forbidden)
    ));
    tx.commit().await?;
    let work_pool = &pool;
    let planner_store = &store;
    let reserve = |lease| async move {
        let mut tx = work_pool.begin().await.expect("begin planning reservation");
        let evidence = reserve_planning_in(planner_store, &mut tx, lease, None)
            .await
            .expect("reserve current PLAN lease");
        tx.commit().await.expect("commit planning reservation");
        evidence
    };
    let prior_requests: Option<String> =
        sqlx::query_scalar("SELECT value FROM public.params WHERE name='WORK_AGENT_MAX_REQUESTS'")
            .fetch_one(&pool)
            .await?;
    sqlx::query("UPDATE public.params SET value='17' WHERE name='WORK_AGENT_MAX_REQUESTS'")
        .execute(&pool)
        .await?;
    let (planning, retry) = tokio::join!(reserve(recoverable), reserve(recoverable));
    assert_eq!(planning, retry);
    let exhausted = reserve(exhausted).await;
    let previous_limit: Option<Option<String>> =
        sqlx::query_scalar("SELECT value FROM public.params WHERE name='WORK_PLAN_MAX_LEAVES'")
            .fetch_optional(&pool)
            .await?;
    sqlx::query(
        "INSERT INTO public.params(name,value) VALUES('WORK_PLAN_MAX_LEAVES','1')
         ON CONFLICT(name) DO UPDATE SET value=EXCLUDED.value",
    )
    .execute(&pool)
    .await?;
    let over_limit = reserve(over_limit).await;
    sqlx::query("UPDATE public.params SET value=$1 WHERE name='WORK_AGENT_MAX_REQUESTS'")
        .bind(prior_requests)
        .execute(&pool)
        .await?;
    sqlx::query("UPDATE public.params SET value='3' WHERE name='WORK_PLAN_MAX_LEAVES'")
        .execute(&pool)
        .await?;
    for evidence in [planning, exhausted, over_limit] {
        let frozen = store.read(evidence.inference_id).await?;
        assert_eq!(frozen.request["llm_id"], high_model);
        assert_eq!(frozen.request["purpose"], "agent.planning");
        assert_eq!(
            frozen.request["api_request"],
            json!({"request_limit":17,"output_retries":2})
        );
    }

    let shutdown = CancellationToken::new();
    let worker = tokio::spawn(worker::serve(pool.clone(), None, shutdown.clone()));
    let results = tokio::time::timeout(Duration::from_secs(12), async {
        loop {
            let recovered = store.read(planning.inference_id).await?;
            let failed = store.read(exhausted.inference_id).await?;
            let size_corrected = store.read(over_limit.inference_id).await?;
            if recovered.status.is_terminal()
                && failed.status.is_terminal()
                && size_corrected.status.is_terminal()
            {
                return Ok::<_, crate::app::inference::store::StoreError>((
                    recovered,
                    failed,
                    size_corrected,
                ));
            }
            tokio::time::sleep(Duration::from_millis(75)).await;
        }
    })
    .await;
    shutdown.cancel();
    let worker_result = worker.await;
    if let Some(value) = previous_limit {
        sqlx::query("UPDATE public.params SET value=$1 WHERE name='WORK_PLAN_MAX_LEAVES'")
            .bind(value)
            .execute(&pool)
            .await?;
    } else {
        sqlx::query("DELETE FROM public.params WHERE name='WORK_PLAN_MAX_LEAVES'")
            .execute(&pool)
            .await?;
    }
    worker_result?;
    let (recovered, failed, size_corrected) = results??;
    assert_eq!(
        failed.status,
        InferenceState::Failed,
        "{:?}",
        failed.attempts
    );
    assert_eq!(failed.attempts[0].call_ids.len(), 3);
    assert_eq!(recovered.status, InferenceState::Completed);
    assert_eq!(recovered.attempts[0].call_ids.len(), 1);
    assert!((recovered.cost - 0.013).abs() < 1e-9);
    {
        let corrected = &size_corrected;
        assert_eq!(
            corrected.status,
            InferenceState::Completed,
            "{:?}",
            corrected.attempts
        );
        let [first_call, second_call] = corrected.attempts[0].call_ids.as_slice() else {
            panic!("a corrected plan must have two physical receipts")
        };
        let mut db = pool.acquire().await?;
        for call in [first_call, second_call] {
            let trace = crate::app::inference::store::hydrate_trace(&mut db, *call).await?
                .expect("an authorized inspection can recover the planner's original context");
            assert_eq!(trace["system_prompt"], corrected.request["system_prompt"]);
            assert_eq!(trace["request_messages"], corrected.request["history"]);
        }
        drop(db);
        let rejected: (String, Value) = sqlx::query_as(
            "SELECT c.status,e.payload FROM public.llm_calls c JOIN public.llm_call_events e ON e.call_id=c.id
             WHERE c.id=$1 AND e.payload->>'kind'='result'",
        )
        .bind(first_call)
        .fetch_one(&pool)
        .await?;
        assert_eq!(rejected.0, "failed");
        assert!(rejected.1["result"]["structured_output"].is_null());
        let predecessor: Value = sqlx::query_scalar(
            "SELECT payload#>'{request,output_retry_of}' FROM public.llm_call_events
             WHERE call_id=$1 AND sequence=1",
        )
        .bind(second_call)
        .fetch_one(&pool)
        .await?;
        assert_eq!(predecessor, json!(first_call));
        assert!(
            (corrected.cost - 0.026).abs() < 1e-9,
            "cost was {}",
            corrected.cost
        );
    }
    assert!(
        (failed.cost - 0.039).abs() < 1e-9,
        "cost was {}",
        failed.cost
    );
    let mut tx = pool.begin().await?;
    assert!(matches!(
        publish_in(&store, &mut tx, exhausted).await,
        Err(PlanPublishError::Conflict)
    ));
    let children = publish_in(&store, &mut tx, planning)
        .await
        .expect("publish a valid two-item leaf without a correction");
    let capped_children = publish_in(&store, &mut tx, over_limit)
        .await
        .expect("publish plan corrected under its frozen limit");
    tx.commit().await?;
    assert_eq!(children.len(), 1);
    assert_eq!(capped_children.len(), 1);
    let root_cost: f64 = sqlx::query_scalar("SELECT cost FROM public.work WHERE id=$1")
        .bind(planning.work_id)
        .fetch_one(&pool)
        .await?;
    assert!((root_cost - 0.023).abs() < 1e-9);
    let failed_children: i64 =
        sqlx::query_scalar("SELECT count(*) FROM public.work WHERE parent_id=$1")
            .bind(exhausted.work_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(failed_children, 0);
    let journal: Vec<(Uuid, String, i32)> = sqlx::query_as(
        "SELECT work_attempt_id,purpose,llm_id FROM public.llm_calls
         WHERE work_id=ANY($1) ORDER BY started_at",
    )
    .bind(&[planning.work_id, exhausted.work_id, over_limit.work_id][..])
    .fetch_all(&pool)
    .await?;
    assert_eq!(journal.len(), 6);
    assert!(journal.iter().all(|(id, purpose, model)| {
        [
            planning.attempt_id,
            exhausted.attempt_id,
            over_limit.attempt_id,
        ]
        .contains(id)
            && purpose == PURPOSE
            && *model == high_model
    }));
    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 6);
    for raw in requests.iter() {
        assert_eq!(raw["model"], "fixture-planner-high");
        assert_eq!(raw["temperature"], 0.0);
        assert!(raw["max_tokens"].is_null() && raw["max_completion_tokens"].is_null());
        assert_eq!(raw["tools"][0]["function"]["name"], "final_result");
    }
    {
        let (feedback, expected_tool) = ("Plan too large", "call_fixture_limit");
        let correction = requests
            .iter()
            .find_map(|request| {
                let messages = request["messages"].as_array()?;
                messages.iter().find(|message| {
                    message["role"] == "tool" && message["content"].to_string().contains(feedback)
                })
            })
            .expect("semantic rejection produced a correction for the original output tool");
        assert_eq!(correction["tool_call_id"], expected_tool);
    }
    upstream_work.abort();
    Ok(())
}

async fn seed_models(pool: &PgPool, upstream: &str) -> TestResult<(i32, i32, i32)> {
    let fixture = Uuid::new_v4().simple();
    let mut tx = pool.begin().await?;
    let requester: i32 = sqlx::query_scalar(
        "INSERT INTO public.users (email,hashed_password,is_active)
         VALUES($1,'synthetic',true) RETURNING id",
    )
    .bind(format!("work-planner-{fixture}@example.invalid"))
    .fetch_one(&mut *tx)
    .await?;
    let title: i32 = sqlx::query_scalar(
        "INSERT INTO public.titles (label,gender) VALUES ('Synthetic','F') RETURNING id",
    )
    .fetch_one(&mut *tx)
    .await?;
    let provider: i32 = sqlx::query_scalar(
        "INSERT INTO public.llm_providers (name,base_url,max_concurrent_calls)
         VALUES($1,$2,3) RETURNING id",
    )
    .bind(format!("planner-{fixture}"))
    .bind(upstream)
    .fetch_one(&mut *tx)
    .await?;
    let models: Vec<i32> = sqlx::query_scalar(
        "INSERT INTO public.llms
           (llm_provider_id,code,llm_name,label,cost_per_input_token,cost_per_output_token)
         VALUES($1,$2,'fixture-planner-standard','Synthetic standard',1000,2000),
               ($1,$3,'fixture-planner-high','Synthetic high',1000,2000) RETURNING id",
    )
    .bind(provider)
    .bind(format!("planner-std-{fixture}"))
    .bind(format!("planner-hi-{fixture}"))
    .fetch_all(&mut *tx)
    .await?;
    let profile: i32 = sqlx::query_scalar(
        "INSERT INTO public.llm_profiles (code,label,created_at,updated_at,text_standard_llm_id,text_high_llm_id)
         VALUES($1,'Synthetic profile',now(),now(),$2,$3) RETURNING id",
    ).bind(format!("planner-{fixture}")).bind(models[0]).bind(models[1])
        .fetch_one(&mut *tx).await?;
    let agent: i32 = sqlx::query_scalar(
        "INSERT INTO public.agents (code,user_id,title_id,first_name,last_name,profile_id)
         VALUES($1,$2,$3,'Synthetic','Planner',$4) RETURNING id",
    )
    .bind(format!("planner-{fixture}"))
    .bind(requester)
    .bind(title)
    .bind(profile)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok((agent, requester, models[1]))
}

async fn seed_plan_lease(
    pool: &PgPool,
    agent: i32,
    requester: i32,
    label: &str,
) -> TestResult<PlanningLease> {
    let lease = PlanningLease {
        work_id: Uuid::new_v4(),
        attempt_id: Uuid::new_v4(),
        lease_token: Uuid::new_v4(),
    };
    let dispatch_attempt = Uuid::new_v4();
    let dispatch_run = Uuid::new_v4();
    let dispatch_inference = Uuid::new_v4();
    let data = json!({"language":"en","execution_scope":{
        "schema_version":"galaris.execution-scope/v1","revision":1,
        "source_work_id":lease.work_id,"delivery_owner_work_id":lease.work_id,
        "requirements":[{
            "key":"demand","instruction":"Explain the synthetic objective.",
            "source_reference":format!("galaris://work/{}",lease.work_id),
        }],
        "grants":[],
    }});
    let dispatch = json!({
        "success":true,"driver_code":"internal",
        "decision":{"route":"PLAN","effort":"high","organization":"direct","clarification_questions":[]},
        "decision_inference":{"run_id":dispatch_run,"inference_id":dispatch_inference},
    });
    let mut tx = pool.begin().await?;
    sqlx::query(
        "INSERT INTO public.work
           (id,label,objective,objective_media_type,status,ai,cost,effort,agent_id,requester_user_id,
            attempt_count,lease_owner,lease_token,lease_expires_at,data,dispatch_result)
         VALUES($1,$2,'<p>Explain the synthetic objective.</p>','text/html','PLAN',false,0.01,'high',
                $3,$4,2,$5,$6,clock_timestamp()+interval '10 minutes',$7,$8)",
    ).bind(lease.work_id).bind(label).bind(agent).bind(requester).bind(WORKER).bind(lease.lease_token)
        .bind(data).bind(dispatch).execute(&mut *tx).await?;
    sqlx::query(
        "INSERT INTO public.work_attempts
           (id,work_id,attempt_number,phase,status,worker_id,lease_token,finished_at,data)
         VALUES($1,$2,1,'CREATE','SUCCESS',$3,$4,clock_timestamp(),$5),
               ($6,$2,2,'PLAN','CLAIMED',$3,$7,NULL,'{}')",
    )
    .bind(dispatch_attempt)
    .bind(lease.work_id)
    .bind(WORKER)
    .bind(Uuid::new_v4())
    .bind(
        json!({"agent_run":{"work_step":"dispatch","request_run_id":dispatch_run},
                     "native_text":{"inference_id":dispatch_inference}}),
    )
    .bind(lease.attempt_id)
    .bind(lease.lease_token)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(lease)
}

async fn planner_model(
    State(requests): State<Arc<Mutex<Vec<Value>>>>,
    Json(request): Json<Value>,
) -> impl IntoResponse {
    let name = request["tools"][0]["function"]["name"].clone();
    let messages = request["messages"].to_string();
    let recoverable = messages.contains("Work: Recoverable");
    let over_limit = messages.contains("Work: Leaf cap correction");
    let corrected = request["messages"].as_array().is_some_and(|messages| {
        messages
            .iter()
            .any(|message| message["role"] == "tool" || message["role"] == "assistant")
    });
    requests.lock().unwrap().push(request);
    let arguments = if recoverable || over_limit {
        let leaf = json!({
            "objective":"<p>Explain the synthetic objective.</p>","label":"First",
            "requirement_ids":["demand"],"effort":"standard","tools":[],"steps":[],
            "item_count":if recoverable && !corrected { 2 } else { 1 },
            "item_work":"substantial","collection":null,
        });
        let steps = if over_limit && !corrected {
            let mut second = leaf.clone();
            second["label"] = json!("Second");
            vec![leaf, second]
        } else {
            vec![leaf]
        };
        json!({"steps":steps})
    } else {
        json!({"steps":"fixture invalid type"})
    };
    let call_id = match (corrected, over_limit) {
        (true, _) => "call_fixture_corrected",
        (false, true) => "call_fixture_limit",
        (false, false) => "call_fixture",
    };
    let tool = json!({
        "id":"completion_fixture_planner","object":"chat.completion.chunk","created":1,
        "model":"fixture-planner-high","choices":[{"index":0,"delta":{
            "role":"assistant","tool_calls":[{"index":0,"id":call_id,"type":"function",
                "function":{"name":name,"arguments":arguments.to_string()}}]
        },"finish_reason":null}]
    });
    let end = json!({
        "id":"completion_fixture_planner","object":"chat.completion.chunk","created":1,
        "model":"fixture-planner-high","choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}],
        "usage":{"prompt_tokens":7,"completion_tokens":3,"total_tokens":10}
    });
    (
        [(CONTENT_TYPE, "text/event-stream")],
        format!("data: {tool}\n\ndata: {end}\n\ndata: [DONE]\n\n"),
    )
}
