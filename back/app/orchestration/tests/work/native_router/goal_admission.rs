use super::*;
use crate::app::{inference::embedded_anthropic::fixture as anthropic, llm::fixture_catalog::with_catalog_slot};
use crate::app::orchestration::work::{
    goal_outcome::{TerminalStatus, load_terminal},
    scheduled_admission::{GoalDraft, admit_goal},
};

const OBJECTIVE: &str = "<p>Compute the synthetic Goal summary. The source mentions @plan.</p>";
const ORIGINAL: &str = "<p>Report the synthetic measure.</p>";

#[tokio::test]
#[ignore = "requires disposable PostgreSQL and the pinned Claude Agent executable"]
async fn postgres_work_scheduled_goal_admission_is_atomic_and_executes_once()
-> Result<(), Box<dyn std::error::Error>> {
    let pool = PgPoolOptions::new()
        .max_connections(12)
        .connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?)
        .await?;
    exercise(pool, DispatchMode::Text).await
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DispatchMode {
    Text,
    Decision,
    DecisionFallback,
}

#[derive(Default)]
struct ProviderProbe {
    native: AtomicUsize,
    low: AtomicUsize,
    executor: AtomicUsize,
    fail_native: bool,
}

impl ProviderProbe {
    fn observed(&self) -> (usize, usize, usize) {
        (
            self.native.load(Ordering::SeqCst),
            self.low.load(Ordering::SeqCst),
            self.executor.load(Ordering::SeqCst),
        )
    }
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL and the pinned Claude Agent executable"]
async fn postgres_work_goal_decision_dispatch_uses_live_authority_and_low_fallback()
-> Result<(), Box<dyn std::error::Error>> {
    let pool = PgPoolOptions::new()
        .max_connections(12)
        .connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?)
        .await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await?,
        "rust_test"
    );
    with_catalog_slot(&pool, "openrouter", async {
        exercise(pool.clone(), DispatchMode::Decision).await?;
        exercise(pool.clone(), DispatchMode::DecisionFallback).await
    })
    .await
}

async fn exercise(pool: PgPool, mode: DispatchMode) -> Result<(), Box<dyn std::error::Error>> {
    // Keep the large workflow future out of the nested provider fixtures'
    // stack frames, including in unoptimized coverage builds.
    let scenario = Box::pin(run(pool.clone(), mode));
    with_catalog_slot(&pool, "anthropic-api", scenario).await
}

async fn run(pool: PgPool, mode: DispatchMode) -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Uuid::new_v4().simple();
    let (owner, _) = user(&pool, &format!("goal-work-owner-{fixture}"), "en").await;
    let (requester, _) = user(&pool, &format!("goal-work-requester-{fixture}"), "fr").await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let upstream_url = format!("http://{}", listener.local_addr()?);
    let calls = Arc::new(ProviderProbe {
        fail_native: mode == DispatchMode::DecisionFallback,
        ..Default::default()
    });
    let upstream = Router::new()
        .route("/v1/chat/completions", post(model))
        .route("/v1/messages", post(executor))
        .route("/v1/messages/count_tokens", post(anthropic::count_tokens))
        .route("/api/alpha/decisions", post(specialized_decision))
        .with_state(calls.clone());
    let upstream_task = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
    let provider: i32 = sqlx::query_scalar(
        "INSERT INTO llm_providers(name,base_url,max_concurrent_calls,user_id) VALUES($1,$2,2,$3) RETURNING id",
    ).bind(format!("Synthetic Goal provider {fixture}")).bind(format!("{upstream_url}/v1")).bind(requester).fetch_one(&pool).await?;
    let llm: i32 = sqlx::query_scalar(
        "INSERT INTO llms(llm_provider_id,code,llm_name,label) VALUES($1,$2,'synthetic-goal','Synthetic goal') RETURNING id",
    ).bind(provider).bind(format!("synthetic-goal-{fixture}")).fetch_one(&pool).await?;
    let low: i32 = sqlx::query_scalar(
        "INSERT INTO llms(llm_provider_id,code,llm_name,label) VALUES($1,$2,'synthetic-goal-low','Synthetic low') RETURNING id",
    ).bind(provider).bind(format!("synthetic-goal-low-{fixture}")).fetch_one(&pool).await?;
    let (decision_provider, decision_model) = if mode != DispatchMode::Text {
        let provider: i32 = sqlx::query_scalar(
            "INSERT INTO llm_providers(name,catalog_code,provider_type,base_url,api_key,user_id)
             VALUES($1,'openrouter','openai_compatible',$2,'synthetic-goal-decision-key',$3) RETURNING id",
        ).bind(format!("Synthetic Goal Decision provider {fixture}")).bind(format!("{upstream_url}/api/v1")).bind(requester)
            .fetch_one(&pool).await?;
        let model: i32 = sqlx::query_scalar(
            "INSERT INTO llms(llm_provider_id,code,llm_name,label,primary_capability,service_capabilities)
             VALUES($1,$2,'synthetic-goal-decision','Synthetic goal Decision','decision','[\"decision\"]') RETURNING id",
        ).bind(provider).bind(format!("synthetic-goal-decision-{fixture}")).fetch_one(&pool).await?;
        (Some(provider), Some(model))
    } else {
        (None, None)
    };
    let profile: i32 = sqlx::query_scalar(
        "INSERT INTO llm_profiles(code,label,created_at,updated_at,text_low_llm_id,text_standard_llm_id,
                   decision_llm_id,decision_fallback_policy)
         VALUES($1,'Synthetic Goal',now(),now(),$2,$3,$4,'text_on_failure') RETURNING id",
    ).bind(format!("synthetic-goal-{fixture}")).bind(low).bind(llm).bind(decision_model).fetch_one(&pool).await?;
    let title: i32 =
        sqlx::query_scalar("INSERT INTO titles(label,gender) VALUES('Synthetic','F') RETURNING id")
            .fetch_one(&pool)
            .await?;
    let agent: i32 = sqlx::query_scalar(
        "INSERT INTO agents(code,user_id,title_id,first_name,last_name,agent_driver,profile_id)
         VALUES($1,$2,$3,'Synthetic','Goal runner','internal',$4) RETURNING id",
    )
    .bind(format!("goal-work-agent-{fixture}"))
    .bind(owner)
    .bind(title)
    .bind(profile)
    .fetch_one(&pool)
    .await?;
    crate::app::skill::disable_shared_for_test(&pool, agent).await?;
    let (goal, cycle, document, blocker) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    let mut setup = pool.begin().await?;
    sqlx::query("INSERT INTO share_configs(id,resource_kind) VALUES($1,'document')")
        .bind(document)
        .execute(&mut *setup)
        .await?;
    sqlx::query("INSERT INTO documents(id,share_id,share_kind,title,provider_code,resource_id,content_hash,owner_agent_id,content)
                VALUES($1,$1,'document','Synthetic Goal tracking','native',$1::uuid::text,'synthetic',$2,'<p>Synthetic tracking</p>')")
        .bind(document).bind(agent).execute(&mut *setup).await?;
    let intent: chrono::DateTime<Utc> = sqlx::query_scalar(
        "INSERT INTO goals(id,agent_id,requester_user_id,title,description,tracking_document_id,manual_run_requested_at)
         VALUES($1,$2,$3,'Synthetic Goal',$4,$5,clock_timestamp()) RETURNING manual_run_requested_at",
    ).bind(goal).bind(agent).bind(requester).bind(ORIGINAL).bind(document).fetch_one(&mut *setup).await?;
    sqlx::query("INSERT INTO work(id,label,status,ai,cost,agent_id,lease_token,lease_owner,lease_expires_at)
                 VALUES($1,'Occupied slot','EXEC',false,0,$2,$3,'fixture',clock_timestamp()+interval '60 seconds')")
        .bind(blocker).bind(agent).bind(Uuid::new_v4()).execute(&mut *setup).await?;
    let limit: Option<String> = sqlx::query_scalar(
        "UPDATE params SET value=value WHERE name='WORK_SCHEDULER_MAX_CONCURRENCY_PER_USER' RETURNING value",
    ).fetch_one(&mut *setup).await?;
    sqlx::query("UPDATE params SET value='1' WHERE name='WORK_SCHEDULER_MAX_CONCURRENCY_PER_USER'")
        .execute(&mut *setup)
        .await?;
    setup.commit().await?;

    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".into());
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    anthropic::configure(&pool, llm, None, &format!("{upstream_url}/v1"), &encryption).await;
    let draft = |objective| GoalDraft {
        goal,
        cycle,
        agent,
        requester: Some(requester),
        label: "Synthetic Goal — cycle 1",
        objective,
        original_demand: ORIGINAL,
    };
    let absent = || async {
        let rows: (i64, i64, i64) = sqlx::query_as(
            "SELECT
              (SELECT count(*) FROM work WHERE goal_id=$1),
              (SELECT count(*) FROM goal_cycles WHERE goal_id=$1),
              (SELECT count(*) FROM llm_inferences WHERE requester_user_id=$2)",
        )
        .bind(goal)
        .bind(requester)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(rows, (0, 0, 0));
    };
    let mut saturated = pool.begin().await?;
    let pending: chrono::DateTime<Utc> =
        sqlx::query_scalar("SELECT manual_run_requested_at FROM goals WHERE id=$1 FOR UPDATE")
            .bind(goal)
            .fetch_one(&mut *saturated)
            .await?;
    assert_eq!(pending, intent);
    assert!(matches!(
        admit_goal(&pool, &mut saturated, &encryption, draft(OBJECTIVE)).await,
        Err(LaunchError::Conflict)
    ));
    // Even committing the outer transaction cannot expose the refused draft.
    saturated.commit().await?;
    absent().await;
    sqlx::query("DELETE FROM work WHERE id=$1")
        .bind(blocker)
        .execute(&pool)
        .await?;
    sqlx::query("UPDATE params SET value=$1 WHERE name='WORK_SCHEDULER_MAX_CONCURRENCY_PER_USER'")
        .bind(limit)
        .execute(&pool)
        .await?;

    if let Some(decision_provider) = decision_provider {
        sqlx::query("UPDATE llm_providers SET user_id=$2 WHERE id=$1")
            .bind(decision_provider)
            .bind(owner)
            .execute(&pool)
            .await?;
        let mut denied = pool.begin().await?;
        assert!(matches!(
            admit_goal(&pool, &mut denied, &encryption, draft(OBJECTIVE)).await,
            Err(LaunchError::Inference(
                InferenceError::Forbidden | InferenceError::ModelNotFound
            ))
        ));
        denied.commit().await?;
        absent().await;
        sqlx::query("UPDATE llm_providers SET user_id=$2 WHERE id=$1")
            .bind(decision_provider)
            .bind(requester)
            .execute(&pool)
            .await?;
    }

    let mut abandoned = pool.begin().await?;
    sqlx::query("SELECT id FROM goals WHERE id=$1 FOR UPDATE")
        .bind(goal)
        .execute(&mut *abandoned)
        .await?;
    let attempted = admit_goal(&pool, &mut abandoned, &encryption, draft(OBJECTIVE))
        .await
        .unwrap();
    absent().await;
    abandoned.rollback().await?;
    absent().await;

    let mut tx = pool.begin().await?;
    let pending: chrono::DateTime<Utc> =
        sqlx::query_scalar("SELECT manual_run_requested_at FROM goals WHERE id=$1 FOR UPDATE")
            .bind(goal)
            .fetch_one(&mut *tx)
            .await?;
    assert_eq!(pending, intent);
    let id = admit_goal(&pool, &mut tx, &encryption, draft(OBJECTIVE))
        .await
        .unwrap();
    assert_eq!(id, attempted);
    assert_eq!(
        admit_goal(&pool, &mut tx, &encryption, draft(OBJECTIVE))
            .await
            .unwrap(),
        id
    );
    assert!(matches!(
        admit_goal(
            &pool,
            &mut tx,
            &encryption,
            draft("<p>A different demand.</p>")
        )
        .await,
        Err(LaunchError::Conflict)
    ));
    sqlx::query("INSERT INTO goal_cycles(id,goal_id,work_id,sequence,trigger_kind) VALUES($1,$2,$3,1,'MANUAL')")
        .bind(cycle).bind(goal).bind(id).execute(&mut *tx).await?;
    sqlx::query("UPDATE goals SET manual_run_requested_at=NULL WHERE id=$1")
        .bind(goal)
        .execute(&mut *tx)
        .await?;
    absent().await;
    tx.commit().await?;

    let stored: (Uuid, i32, Value) =
        sqlx::query_as("SELECT goal_id, requester_user_id, data FROM work WHERE id=$1")
            .bind(id)
            .fetch_one(&pool)
            .await?;
    assert_eq!((stored.0, stored.1), (goal, requester));
    let data = stored.2;
    assert_eq!(data["goal_cycle_id"], json!(cycle));
    assert_eq!(
        data["native_goal_admission"]["schema_version"],
        "galaris.goal-work-admission/v1"
    );
    assert_eq!(data["retention_reasons"], json!(["goal_judgement"]));
    assert_eq!(
        data["execution_scope"]["requirements"][0],
        json!({"key":"demand","instruction":ORIGINAL,
        "source_reference":format!("galaris://goal/{goal}")})
    );
    assert_eq!(data["execution_scope"]["grants"], json!([]));
    assert_eq!(calls.observed(), (0, 0, 0));
    let mut before = pool.begin().await?;
    assert!(load_terminal(&mut before, goal, cycle, id).await?.is_none());
    before.rollback().await?;

    let shutdown = CancellationToken::new();
    let gateway = anthropic::gateway(&pool, &encryption, &shutdown).await?;
    let work_worker = tokio::spawn(native_text::serve(
        pool.clone(),
        Some(encryption.clone()),
        shutdown.clone(),
    ));
    let inference_worker = tokio::spawn(worker::serve(
        pool.clone(),
        Some(encryption.clone()),
        shutdown.clone(),
    ));
    let outcome: (String, Option<Value>) = tokio::time::timeout(Duration::from_secs(25), async {
        loop {
            let result: (String, Option<Value>) =
                sqlx::query_as("SELECT status::text,execution_result FROM work WHERE id=$1")
                    .bind(id)
                    .fetch_one(&pool)
                    .await
                    .unwrap();
            if matches!(result.0.as_str(), "SUCCESS" | "ERROR") {
                break result;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await?;
    assert_eq!(outcome.0, "SUCCESS", "{outcome:?}");
    let original_summary = fixture_summary();
    assert!(original_summary.chars().count() > 20_000);
    let mut projection = outcome.1.unwrap();
    assert!(projection["result"].as_str().unwrap().chars().count() <= 4_000);
    assert!(projection.get("prompt").is_none() && projection.get("messages").is_none());
    let mut db = pool.acquire().await?;
    assert!(crate::app::orchestration::work::result_content::answer(
        &mut db, Uuid::new_v4(), &projection["native_result"],
    ).await.is_err());
    let reference = &projection["native_result"];
    let answers = crate::app::orchestration::work::result_content::answers_and_tools(
        &mut db, &[(id, reference), (id, reference)],
    ).await?;
    assert_eq!(answers.len(), 1);
    assert_eq!(answers[&id].0, original_summary);
    assert!(crate::app::orchestration::work::result_content::answers_and_tools(
        &mut db, &[(id, reference), (Uuid::new_v4(), reference)],
    ).await.is_err());
    let mut dossier = json!({"execution_result":projection});
    let mut historical = json!({"execution_result":{"result":"Earlier inline answer"}});
    crate::app::orchestration::work::result_content::hydrate_works(
        &mut db, &mut [(id, &mut dossier), (Uuid::new_v4(), &mut historical)],
    ).await?;
    assert_eq!(dossier["execution_result"]["result"], original_summary);
    assert_eq!(historical["execution_result"]["result"], "Earlier inline answer");
    let source = serde_json::from_value(projection["native_result"]["inference"].clone())?;
    crate::app::orchestration::work::result_content::hydrate(&mut db, id, &mut projection).await?;
    assert_eq!(projection["result"], original_summary);
    assert!(projection.get("native_result").is_none());
    // The Goal report must also reconstruct tools absent from the SQL preview.
    let mut report = pool.begin().await?;
    sqlx::query("UPDATE work SET execution_result=execution_result-'tools_used' WHERE id=$1")
        .bind(id)
        .execute(&mut *report)
        .await?;
    let (_, _, body) = crate::app::goal::memory_source::cycles(&mut report, goal, &[cycle], agent)
        .await?
        .pop()
        .expect("one verified Goal report");
    assert_eq!(body["result"], original_summary);
    assert_eq!(body["tools"], projection["tools_used"]);
    report.rollback().await?;
    // A long resumption can contribute many more physical calls than the
    // final attempt. Preserve the Work owner's complete ordered receipt.
    let many = json!((0..256).map(|_| Uuid::new_v4()).collect::<Vec<_>>());
    projection["metadata"]["llm_call_ids"] = many.clone();
    assert!(crate::app::orchestration::work::result_content::compact(&mut db, id, source, &mut projection).await?);
    assert!(projection["metadata"].to_string().len() < 4096);
    crate::app::orchestration::work::result_content::hydrate(&mut db, id, &mut projection).await?;
    assert_eq!(projection["metadata"]["llm_call_ids"], many);
    // Work may reject publication after the provider succeeded. No reader
    // may replace that denial with the successful provider transcript.
    let denied = json!({
        "schema_version": "galaris.execution-result/v2", "success": false,
        "metadata": {"error_code":"forbidden"}, "result": "", "messages": [],
        "failure": {"code":"runtime","effects":"none","retry":"never","message":"Denied"},
        "tools_used": vec!["synthetic_read"; 512],
    });
    let mut failure = denied.clone();
    assert!(crate::app::orchestration::work::result_content::compact(&mut db, id, source, &mut failure).await?);
    assert!(failure.get("native_result").is_none() && failure.get("tools_used").is_none());
    assert!(crate::app::orchestration::work::result_content::answer(&mut db, id, &failure["native_failure"]).await.is_err());
    crate::app::orchestration::work::result_content::hydrate(&mut db, id, &mut failure).await?;
    assert_eq!(failure, denied);
    drop(db);
    let expected_calls = match mode {
        DispatchMode::Text => (0, 1, 1),
        DispatchMode::Decision => (1, 0, 1),
        DispatchMode::DecisionFallback => (1, 1, 1),
    };
    assert_eq!(calls.observed(), expected_calls);
    let physical: Vec<(i32,String,Uuid,Uuid,i32,bool,Option<i32>)> = sqlx::query_as(
        "SELECT llm_id,purpose,work_attempt_id,agent_run_id,requester_user_id,stream,fallback_from_llm_id
         FROM llm_calls WHERE work_id=$1 ORDER BY started_at,id",
    ).bind(id).fetch_all(&pool).await?;
    let expected_models: Vec<i32> = decision_model
        .into_iter()
        .chain((mode != DispatchMode::Decision).then_some(low))
        .chain([llm])
        .collect();
    assert_eq!(
        physical.iter().map(|call| call.0).collect::<Vec<_>>(),
        expected_models
    );
    let (exec, dispatch) = physical.split_last().unwrap();
    assert_eq!((&*exec.1, exec.4, exec.5), ("agent.exec", requester, true));
    assert!(dispatch.iter().all(|leg| leg.1 == "agent.dispatch"
        && leg.4 == requester
        && leg.2 == dispatch[0].2
        && leg.3 == dispatch[0].3));
    assert_ne!(dispatch[0].2, exec.2);
    let (result,inference,request):(Value,Uuid,Value)=sqlx::query_as(
        "SELECT w.dispatch_result,i.id,i.request FROM public.work w
         JOIN public.llm_inferences i ON w.dispatch_result#>'{decision_inference,inference_id}'=to_jsonb(i.id)
         WHERE w.id=$1")
        .bind(id).fetch_one(&pool).await?;
    assert!(request.get("prompt").is_none());
    let frozen = crate::app::inference::store::hydrate_input(inference, request).await?;
    let prompt = frozen["prompt"].as_str().unwrap();
    assert!(prompt.contains("@plan"));
    let trace = &result["decision_inference"];
    assert_eq!(trace["attempt_id"], json!(dispatch[0].2));
    assert_eq!(trace["run_id"], json!(dispatch[0].3));
    assert_eq!(trace["requested_model_id"], dispatch[0].0);
    assert_eq!(
        trace["prompt_sha256"],
        hex::encode(<sha2::Sha256 as sha2::Digest>::digest(prompt.as_bytes()))
    );
    assert_eq!(
        result["pipeline_policy"]["dispatch_choices"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    if let Some(decision) = decision_model {
        assert!(!dispatch[0].5);
        assert_eq!(result["decision"]["language"], "zh");
        // A high-effort decision still applies with only a standard executor,
        // and the fallback remains visible independently of Decision fallback.
        let high = mode == DispatchMode::Decision;
        let (effort, identity, output): (String, Value, Value) = sqlx::query_as(
            "SELECT w.effort,a.data->'agent_run',w.execution_result
             FROM work w JOIN work_attempts a ON a.id=$2 AND a.work_id=w.id WHERE w.id=$1",
        )
        .bind(id)
        .bind(exec.2)
        .fetch_one(&pool)
        .await?;
        assert_eq!(effort, if high { "high" } else { "standard" });
        assert_eq!(identity["effort"], effort);
        assert_eq!(identity["executor_profile_effort"], "standard");
        assert_eq!(output["metadata"]["model_fallback_used"], high);
        let kind = if mode == DispatchMode::DecisionFallback {
            "text"
        } else {
            "specialized"
        };
        assert_eq!(
            result["decision_inference"]["provider_decision"]["source"],
            kind
        );
        if mode == DispatchMode::DecisionFallback {
            assert_eq!(dispatch[1].6, Some(decision));
        }
    }

    let mut judgment = pool.begin().await?;
    sqlx::query("SELECT id FROM goals WHERE id=$1 FOR NO KEY UPDATE")
        .bind(goal)
        .execute(&mut *judgment)
        .await?;
    sqlx::query("SELECT id FROM goal_cycles WHERE id=$1 AND work_id=$2 FOR NO KEY UPDATE")
        .bind(cycle)
        .bind(id)
        .execute(&mut *judgment)
        .await?;
    assert!(
        load_terminal(&mut judgment, goal, Uuid::new_v4(), id)
            .await?
            .is_none()
    );
    assert!(
        load_terminal(&mut judgment, Uuid::new_v4(), cycle, id)
            .await?
            .is_none()
    );
    let settled = load_terminal(&mut judgment, goal, cycle, id)
        .await?
        .expect("the Goal cycle can consume the actual Work completion");
    let history: (Uuid, i32, chrono::DateTime<Utc>, f64, Value) = sqlx::query_as(
        "SELECT a.id,w.revision,a.finished_at,w.cost,w.data->'retention_reasons'
         FROM work w JOIN work_attempts a ON a.work_id=w.id AND a.attempt_number=w.attempt_count
         WHERE w.id=$1",
    )
    .bind(id)
    .fetch_one(&mut *judgment)
    .await?;
    assert_eq!(settled.status, TerminalStatus::Success);
    assert_eq!(settled.context.as_deref(), Some(original_summary.as_str()));
    assert_eq!(
        (
            settled.attempt_id,
            settled.revision,
            settled.finished_at,
            settled.cost
        ),
        (history.0, history.1, history.2, history.3)
    );
    assert_eq!(history.4, json!(["goal_judgement"]));
    assert_eq!(
        load_terminal(&mut judgment, goal, cycle, id).await?,
        Some(settled)
    );
    judgment.commit().await?;

    let mut replay = pool.begin().await?;
    sqlx::query("SELECT id FROM goals WHERE id=$1 FOR UPDATE")
        .bind(goal)
        .execute(&mut *replay)
        .await?;
    assert_eq!(
        admit_goal(&pool, &mut replay, &encryption, draft(OBJECTIVE))
            .await
            .unwrap(),
        id
    );
    replay.commit().await?;
    let linked: (Uuid, Option<chrono::DateTime<Utc>>, i64, i64) = sqlx::query_as(
        "SELECT c.work_id,g.manual_run_requested_at,(SELECT count(*) FROM work_attempts WHERE work_id=c.work_id),
            (SELECT count(*) FROM llm_calls WHERE work_id=c.work_id)
         FROM goal_cycles c JOIN goals g ON g.id=c.goal_id WHERE c.id=$1",
    ).bind(cycle).fetch_one(&pool).await?;
    assert_eq!(linked, (id, None, 2, physical.len() as i64));
    shutdown.cancel();
    work_worker.await?;
    inference_worker.await?;
    gateway.abort();
    let _ = gateway.await;

    let editor = role(&pool, &format!("goal-work-editor-{fixture}")).await;
    sqlx::query(
        "INSERT INTO role_privileges (role_id,privilege_id)
                 SELECT $1,id FROM privileges WHERE code='WORK_EDIT'",
    )
    .bind(editor)
    .execute(&pool)
    .await?;
    sqlx::query("INSERT INTO assignments (user_id,role_id,is_default) VALUES ($1,$2,true)")
        .bind(owner)
        .bind(editor)
        .execute(&pool)
        .await?;
    let cancelled_cycle = Uuid::new_v4();
    let mut next = pool.begin().await?;
    sqlx::query("SELECT id FROM goals WHERE id=$1 FOR NO KEY UPDATE")
        .bind(goal)
        .execute(&mut *next)
        .await?;
    let cancelled_work = admit_goal(
        &pool,
        &mut next,
        &encryption,
        GoalDraft {
            cycle: cancelled_cycle,
            label: "Synthetic Goal — cycle 2",
            ..draft(OBJECTIVE)
        },
    )
    .await
    .unwrap();
    sqlx::query("INSERT INTO goal_cycles(id,goal_id,work_id,sequence,trigger_kind) VALUES($1,$2,$3,2,'MANUAL')")
        .bind(cancelled_cycle).bind(goal).bind(cancelled_work).execute(&mut *next).await?;
    let revision: i32 = sqlx::query_scalar("SELECT revision FROM work WHERE id=$1")
        .bind(cancelled_work)
        .fetch_one(&mut *next)
        .await?;
    next.commit().await?;
    native_control::cancel(
        &pool,
        cancelled_work,
        owner,
        Some(editor),
        revision,
        "Synthetic Work cancelled.",
    )
    .await
    .unwrap();
    let mut provisional = pool.begin().await?;
    assert!(
        load_terminal(&mut provisional, goal, cancelled_cycle, cancelled_work)
            .await?
            .is_none()
    );
    provisional.rollback().await?;

    if decision_model.is_some() {
        let inference: Uuid =
            sqlx::query_scalar("SELECT id FROM llm_inferences WHERE authority->>'source_id'=$1")
                .bind(cancelled_work.to_string())
                .fetch_one(&pool)
                .await?;
        let blocked = CancellationToken::new();
        worker::execute(
            inference,
            &crate::app::inference::store::InferenceStore::new(pool.clone()),
            &pool,
            Some(&encryption),
            &blocked,
        )
        .await?;
        assert_eq!(calls.observed(), expected_calls);
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM llm_calls WHERE work_id=$1")
                .bind(cancelled_work)
                .fetch_one(&pool)
                .await?,
            0
        );
    }

    // Let Work acknowledge the cancellation, but do not start an LLM worker.
    let settling = CancellationToken::new();
    let settlement = tokio::spawn(native_text::serve(
        pool.clone(),
        Some(encryption),
        settling.clone(),
    ));
    let cancelled = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let mut tx = pool.begin().await.unwrap();
            let outcome = load_terminal(&mut tx, goal, cancelled_cycle, cancelled_work)
                .await
                .unwrap();
            tx.rollback().await.unwrap();
            if let Some(outcome) = outcome {
                break outcome;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await?;
    assert_eq!(cancelled.status, TerminalStatus::Cancelled);
    assert_eq!(
        cancelled.context.as_deref(),
        Some("Synthetic Work cancelled.")
    );
    assert_eq!(calls.observed(), expected_calls);
    settling.cancel();
    settlement.await?;
    upstream_task.abort();
    sqlx::query("UPDATE llm_providers SET catalog_code=NULL,is_active=false WHERE id=$1")
        .bind(decision_provider)
        .execute(&pool)
        .await?;
    Ok(())
}

async fn model(
    State(calls): State<Arc<ProviderProbe>>,
    Json(request): Json<Value>,
) -> impl IntoResponse {
    let name = request["model"].as_str().unwrap();
    assert!(
        request["messages"]
            .to_string()
            .contains("Compute the synthetic Goal summary")
    );
    let tool = request["tools"][0]["function"]["name"].as_str().unwrap();
    assert_eq!(name, "synthetic-goal-low");
    calls.low.fetch_add(1, Ordering::SeqCst);
    let fallback = request["messages"]
        .to_string()
        .contains("Decision questions (JSON):");
    let arguments = if fallback {
        let questions = request["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|m| m["content"].as_str())
            .filter_map(|text| serde_json::from_str::<Value>(text.lines().last()?).ok())
            .find(|fields| fields["organization"]["criteria"].is_object())
            .expect("fallback choices");
        assert!(questions["organization"]["criteria"].get("clarify").is_none());
        json!({"selections":{"dispatch":"EXEC:standard","language":"zh","organization":"direct"}})
    } else {
        let options = &request["tools"][0]["function"]["parameters"]["properties"]["organization"];
        let allowed = options["enum"].as_array().expect("organization choices");
        assert!(allowed.iter().any(|option| option == "direct"));
        assert!(allowed.iter().any(|option| option == "tracked"));
        assert!(!allowed.iter().any(|option| option == "clarify"));
        json!({"route":"EXEC","effort":"standard","organization":"direct","language":"fr"})
    };
    let delta = json!({"role":"assistant","tool_calls":[{"index":0,"id":"goal_fixture_tool","type":"function",
        "function":{"name":tool,"arguments":arguments.to_string()}}]});
    let reason = "tool_calls";
    let first = json!({"id":"goal_fixture","object":"chat.completion.chunk","created":1,"model":name,
        "choices":[{"index":0,"delta":delta,"finish_reason":null}]});
    let end = json!({"id":"goal_fixture","object":"chat.completion.chunk","created":1,"model":name,
        "choices":[{"index":0,"delta":{},"finish_reason":reason}],"usage":{"prompt_tokens":7,"completion_tokens":3,"total_tokens":10}});
    (
        [(CONTENT_TYPE, "text/event-stream")],
        format!("data: {first}\n\ndata: {end}\n\ndata: [DONE]\n\n"),
    )
}

async fn executor(
    State(calls): State<Arc<ProviderProbe>>,
    headers: HeaderMap,
    Json(request): Json<Value>,
) -> impl IntoResponse {
    assert_eq!(headers["x-api-key"], anthropic::SECRET);
    assert_eq!(request["model"], anthropic::EXECUTOR);
    assert_eq!(request["stream"], true);
    let messages = request["messages"].to_string();
    assert!(messages.contains("Compute the synthetic Goal summary"));
    if calls.native.load(Ordering::SeqCst) > 0 {
        assert!(
            request
                .to_string()
                .contains("Work language: zh")
        );
    }
    let step = calls.executor.fetch_add(1, Ordering::SeqCst);
    anthropic::answer(anthropic::EXECUTOR, step, &fixture_summary())
}

fn fixture_summary() -> String {
    (0..1_000)
        .map(|index| format!("Synthetic Work observation {index:04}"))
        .collect::<Vec<_>>()
        .join("\n")
}

async fn specialized_decision(
    State(calls): State<Arc<ProviderProbe>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> impl IntoResponse {
    calls.native.fetch_add(1, Ordering::SeqCst);
    assert_eq!(
        headers["authorization"],
        "Bearer synthetic-goal-decision-key"
    );
    assert_eq!(body["model"], "synthetic-goal-decision");
    assert!(
        body["state"]
            .as_str()
            .unwrap()
            .contains("Compute the synthetic Goal summary")
    );
    let questions = body["questions"].as_object().unwrap();
    assert_eq!(questions.len(), 3);
    assert!(
        questions["organization"]["criteria"].get("clarify").is_none(),
        "a scheduled Work has no Chat recipient for a clarification"
    );
    assert!(questions["organization"]["criteria"].get("tracked").is_some());
    for (field, supported) in [
        ("dispatch", "EXEC:high"),
        ("language", "zh"),
        ("organization", "direct"),
    ] {
        assert!(questions[field]["criteria"].get(supported).is_some());
    }
    assert!(questions.get("verdict").is_none());
    if calls.fail_native {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    Json(json!({"model":"synthetic-goal-decision","id":"goal-dispatch-decision-fixture",
        "answers":{"dispatch":{"choice":"EXEC:high"},"language":{"choice":"zh"},"organization":{"choice":"direct"}},
        "usage":{"input_tokens":8,"output_tokens":2,"cost":0.01}})).into_response()
}
