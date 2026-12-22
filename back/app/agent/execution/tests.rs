//! Exercise the same admission and read interface as an authenticated caller.
//! Only the provider is scripted. Both claimants run the installed Rig worker.
use std::{sync::Arc, time::Duration};

use axum::{Router, http::HeaderMap};
use futures_util::TryStreamExt;
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::{task::JoinSet, time::timeout};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::{Context, command, get, observe, respond, submit, wire};
use crate::{
    app::llm::{
        inference_router::ownership_tests::token,
        rig::scripted::{Exchange, Reply, ScriptedRig},
        store::InferenceStore,
        worker,
    },
    core::{http::AppState, params::crypto::Encryption, user::Actor},
};

const ANSWER: &str = "The sample contains three items.";
const PROMPT: &str = "Count the synthetic items A, B and C.";
const TRUNCATED: &str = "Return the incomplete synthetic sample.";

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL rust_test"]
async fn postgres_profile_preserves_the_owner_during_managed_recovery() {
    use super::{InferenceAuthority, Profile, managed, store};
    use crate::app::harness::contracts::AIResult;

    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test"
    );
    let store = InferenceStore::new(pool.clone());
    let mut tx = pool.begin().await.unwrap();
    let (run, work, attempt, lease) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    let mut owner = InferenceAuthority {
        manual_driver: true,
        source_kind: Some("work".into()),
        source_id: Some(work.to_string()),
        origin_claim: Some(json!({"inference_id":run,"lease_token":lease,"claim":{
            "driver":"openai_messages","run_id":run,"attempt_id":attempt,"work_id":work,
            "model_id":null,"agent_id":55
        }})),
        ..Default::default()
    };
    let input = json!({"agent_id":55,"llm_id":null,"run_id":run,"prompt":PROMPT,
        "system_prompt":"","purpose":"agent.exec","output":{"kind":"text"},
        "origin":{"kind":"work","work_id":work,"attempt_id":attempt}});
    let dispatch = json!({"route":"exec","effort":"standard","source":"policy"});
    let mut changed = input.clone();
    changed["origin"]["work_id"] = json!(Uuid::new_v4());
    assert!(
        Profile::bind(
            &store,
            &mut tx,
            run,
            &changed,
            &owner,
            None,
            dispatch.clone()
        )
        .is_err()
    );
    owner.manual_driver = false;
    assert!(Profile::bind(&store, &mut tx, run, &input, &owner, None, dispatch.clone()).is_err());
    owner.manual_driver = true;
    for _ in 0..2 {
        let (profile, request) =
            Profile::bind(&store, &mut tx, run, &input, &owner, None, dispatch.clone()).unwrap();
        assert_eq!(request["level"], "agent_run");
        assert!(request.get("llm_id").is_none());
        assert_eq!(
            submit(profile, request).await.unwrap()["execution_id"],
            json!(run)
        );
    }
    managed::start(&mut tx, run).await.unwrap();
    managed::park(&mut tx, run).await.unwrap();
    managed::start(&mut tx, run).await.unwrap();
    managed::start(&mut tx, run).await.unwrap();
    managed::cancel(&mut tx, run).await.unwrap();
    let mut late = AIResult::from_prompts(PROMPT.to_owned(), String::new());
    late.result = ANSWER.to_owned();
    managed::finish(&mut tx, run, Some(&late)).await.unwrap();
    assert!(managed::start(&mut tx, run).await.is_err());
    let states: Vec<String> = sqlx::query_scalar(
        "SELECT state FROM llm_execution_states WHERE inference_id=$1 ORDER BY revision",
    )
    .bind(run)
    .fetch_all(&mut *tx)
    .await
    .unwrap();
    assert_eq!(
        states,
        ["queued", "running", "paused", "running", "cancelled"]
    );
    let (id, reference): (Uuid, Value) =
        sqlx::query_as("SELECT id,result FROM llm_inference_attempts WHERE inference_id=$1")
            .bind(run)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    assert!(reference.get("result").is_none());
    let receipt = store::hydrate_result(run, id, reference).await.unwrap();
    assert_eq!(receipt["success"], false);
    assert_eq!(receipt["result"], "");
    tx.rollback().await.unwrap();
    store::files::cleanup_test_run(run);
}

#[test]
fn idempotency_distinguishes_reordered_prompt_parts() {
    let id = Uuid::new_v4();
    let mut request = json!({"parts":[{"text":"First"},{"text":"Second"}]});
    let original = super::Intent::new(1, "direct", id, &request);
    request["parts"].as_array_mut().unwrap().reverse();
    let reversed = super::Intent::new(1, "direct", id, &request);
    assert_eq!(original.key, reversed.key);
    assert_ne!(original.hash, reversed.hash);
}

#[test]
fn backend_diagnostics_cannot_escape_the_problem_vocabulary() {
    let response = super::failure(Uuid::new_v4(), "private backend detail");
    assert_eq!(response["problem"]["code"], "unavailable");
    assert!(!response.to_string().contains("private backend"));
    wire::validate(&response).unwrap();
}

fn direct(prompt: &'static str, reply: Reply) -> Exchange {
    Exchange::new(
        move |request| {
            matches!(request["messages"].as_array().map(Vec::as_slice), Some([message])
                if message["role"] == "user" && message["content"] == prompt)
                && (request["tools"].is_null() || request["tools"] == json!([]))
        },
        reply,
    )
}

pub(super) async fn serve_model(pool: &PgPool, servers: &mut JoinSet<()>, app: Router) -> i32 {
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", socket.local_addr().unwrap());
    servers.spawn(async move { axum::serve(socket, app).await.unwrap() });
    register_model(pool, &endpoint).await
}

async fn register_model(pool: &PgPool, endpoint: &str) -> i32 {
    let marker = Uuid::new_v4();
    sqlx::query_scalar(
        "WITH provider AS (
           INSERT INTO llm_providers(name,provider_type,base_url,api_key,max_concurrent_calls,is_active)
           VALUES($1,'openai_compatible',$2,'synthetic-provider-only',1,true) RETURNING id
         )
         INSERT INTO llms(llm_provider_id,code,llm_name,label,cost_per_input_token,cost_per_output_token)
         SELECT id,$1,'fixture-direct','Synthetic direct model',1000,2000 FROM provider RETURNING id",
    )
    .bind(format!("direct-{marker}"))
    .bind(endpoint)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn verify_incomplete_answer(
    ctx: &Context<'_>,
    request: &wire::Submit,
    provider: &ScriptedRig,
) {
    let mut body = Value::from(request.clone());
    body["request_id"] = json!(Uuid::new_v4());
    body["content"]["prompts"][0]["parts"][0]["text"] = json!(TRUNCATED);
    let queued = submit(ctx, wire::Submit::try_from(body).unwrap())
        .await
        .unwrap();
    let id = serde_json::from_value(queued["execution_id"].clone()).unwrap();
    let ready = get(ctx, read(id)).await.unwrap();
    command(ctx, control(id, &ready["revision"], "start"))
        .await
        .unwrap();
    drive(ctx, id).await;
    provider.assert_calls(2);
    let events = replay_events(ctx, id, &ready["cursor"]).await;
    let conclusions: Vec<_> = events
        .iter()
        .filter(|e| e["event"]["kind"] == "result")
        .collect();
    assert_eq!(conclusions.len(), 1);
    let result = &conclusions[0]["event"]["result"];
    assert_eq!(result["outcome"], "failed");
    assert_eq!(result["usage"]["input_tokens"], 8);
    assert_eq!(result["usage"]["output_tokens"], 2);
    assert_eq!(result["usage"]["model_calls"], 1);
    assert!(!result.to_string().contains("Private failure detail"));
    let view = get(ctx, read(id)).await.unwrap();
    assert_eq!(view["latest"]["result"], *result);
    assert_eq!(view["status"]["state"], "failed");
    provider.assert_calls(2);
}

fn read(id: Uuid) -> wire::Get {
    wire::Get::try_from(json!({
        "version":1,"type":"get","request_id":Uuid::new_v4(),"execution_id":id
    }))
    .unwrap()
}

fn follow(id: Uuid, after: &Value) -> wire::Observe {
    wire::Observe::try_from(json!({
        "version":1,"type":"observe","request_id":Uuid::new_v4(),"execution_id":id,"after":after
    }))
    .unwrap()
}

fn control(id: Uuid, revision: &Value, action: &str) -> wire::Command {
    wire::Command::try_from(json!({
        "version":1,"type":"command","request_id":Uuid::new_v4(),"execution_id":id,
        "expected_revision":revision,"action":action
    }))
    .unwrap()
}

async fn drive(ctx: &Context<'_>, id: Uuid) {
    let store = InferenceStore::new(ctx.pool.clone());
    let cancel = CancellationToken::new();
    timeout(
        Duration::from_secs(15),
        Box::pin(worker::execute(id, &store, ctx.pool, ctx.key, &cancel)),
    )
    .await
    .expect("the local provider must settle")
    .unwrap();
}

async fn replay_events(ctx: &Context<'_>, id: Uuid, after: &Value) -> Vec<wire::Event> {
    let request = follow(id, after);
    let frames: Vec<_> = timeout(
        Duration::from_secs(5),
        observe(ctx, request.clone()).await.unwrap().try_collect(),
    )
    .await
    .expect("terminal observation must close")
    .unwrap();
    assert!(
        frames
            .iter()
            .all(|event| event.request_id() == request.request_id() && event["cursor"] != *after)
    );
    frames
}

async fn verify_reconnect(
    ctx: &Context<'_>,
    id: Uuid,
    start_cursor: &Value,
    received: &wire::Event,
    finished: &wire::Snapshot,
) {
    let remaining = replay_events(ctx, id, &received["cursor"]).await;
    let all = replay_events(ctx, id, start_cursor).await;
    assert!(
        all.iter()
            .all(|frame| !frame.to_string().contains("localhost:8484"))
    );
    let index = all
        .iter()
        .position(|event| event["cursor"] == received["cursor"])
        .unwrap();
    let expected = &all[index + 1..];
    assert_eq!(expected.len(), remaining.len());
    for (a, b) in expected.iter().zip(&remaining) {
        assert_eq!(a["cursor"], b["cursor"]);
        assert_eq!(a["event"], b["event"]);
        assert_eq!(a["revision"], b["revision"]);
    }
    let results: Vec<_> = remaining
        .iter()
        .filter(|e| e["event"]["kind"] == "result")
        .collect();
    assert_eq!(results.len(), 1);
    assert_eq!(
        results[0]["event"]["producer"],
        received["event"]["producer"]
    );
    assert_eq!(results[0]["event"]["result"], finished["latest"]["result"]);
    assert_eq!(
        remaining.last().unwrap()["event"]["status"]["state"],
        "completed"
    );
    assert_eq!(remaining.last().unwrap()["cursor"], finished["cursor"]);
    assert!(replay_events(ctx, id, &finished["cursor"]).await.is_empty());
}

async fn verify_billing_and_corruption(ctx: &Context<'_>, id: Uuid) {
    let (count, cost): (i64, f64) = sqlx::query_as(
        "SELECT count(*),sum(c.cost) FROM llm_calls c
           JOIN llm_inference_attempts a ON a.id=c.inference_attempt_id
          WHERE a.inference_id=$1",
    )
    .bind(id)
    .fetch_one(ctx.pool)
    .await
    .unwrap();
    assert_eq!(count, 1);
    assert!((cost - 0.013).abs() < 1e-8);

    // Break only the synthetic run's reference. An intact physical receipt
    // cannot substitute for missing committed logical content.
    let pointer: Value = sqlx::query_scalar(
        "SELECT result FROM llm_inference_attempts WHERE inference_id=$1 AND status='completed'",
    )
    .bind(id)
    .fetch_one(ctx.pool)
    .await
    .unwrap();
    assert!(pointer["run_file"].is_string());
    sqlx::query(
        "UPDATE llm_inference_attempts SET result=jsonb_set(result,'{run_file}',to_jsonb(repeat('0',64)))
         WHERE inference_id=$1 AND status='completed'",
    ).bind(id).execute(ctx.pool).await.unwrap();
    let unreadable = get(ctx, read(id)).await;
    sqlx::query(
        "UPDATE llm_inference_attempts SET result=$2 WHERE inference_id=$1 AND status='completed'",
    )
    .bind(id)
    .bind(pointer)
    .execute(ctx.pool)
    .await
    .unwrap();
    let error = unreadable.unwrap_err();
    assert_eq!(error["problem"]["code"], "storage");
    assert!(!error.to_string().contains("/data/runs"));
}

#[cfg(target_os = "linux")]
async fn verify_retained_conclusion(ctx: &Context<'_>, id: Uuid, before: &wire::Snapshot) {
    // Simulate a later provider invoice and clearance by the trace policy.
    // Only the aggregate changes. Replay retains the paid call's conclusion.
    let updated = sqlx::query(
        "UPDATE llm_calls c SET cost=0.025,inference_cost=0.025,cost_estimated=false,
                usage=c.usage || jsonb_build_object('trace_retention','expired')
         FROM llm_inference_attempts a WHERE c.inference_attempt_id=a.id AND a.inference_id=$1",
    )
    .bind(id)
    .execute(ctx.pool)
    .await
    .unwrap();
    assert_eq!(updated.rows_affected(), 1);
    let corrected = get(ctx, read(id)).await.unwrap();
    assert_eq!(corrected["usage"]["cost_usd"], "0.025");
    assert_eq!(corrected["latest"], before["latest"]);
    assert!(!corrected["blocks"].as_array().unwrap().is_empty());
    crate::app::llm::store::files::prune_one(ctx.pool, id, chrono::Utc::now())
        .await
        .unwrap();
    let after = get(ctx, read(id)).await.unwrap();
    assert_eq!(after["blocks"], json!([]));
    assert_eq!(after["latest"], before["latest"]);
    assert_eq!(after["cursor"], before["cursor"]);
    assert!(replay_events(ctx, id, &before["cursor"]).await.is_empty());
}

async fn verify_direct_harness(
    ctx: &Context<'_>,
    other: &Context<'_>,
    request: &wire::Submit,
    provider: &ScriptedRig,
) {
    let mut frame = Value::from(request.clone());
    frame["request_id"] = json!(Uuid::new_v4());
    frame["level"] = json!("agent_call");
    frame["start"] = json!("immediate");
    frame["target_ref"] = json!("driver:missing:0");
    frame["required_capabilities"] = json!(["execute"]);
    assert_eq!(
        submit(ctx, wire::Submit::try_from(frame.clone()).unwrap())
            .await
            .unwrap_err()["problem"]["code"],
        "unsupported",
    );

    let mut tx = ctx.pool.begin().await.unwrap();
    let (target, _, _) = crate::app::harnesses::configuration::direct_internal_target(&mut tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    frame["request_id"] = json!(Uuid::new_v4());
    frame["target_ref"] = json!(target);
    let admitted = submit(ctx, wire::Submit::try_from(frame.clone()).unwrap())
        .await
        .unwrap();
    let id = serde_json::from_value(admitted["execution_id"].clone()).unwrap();
    drive(ctx, id).await;
    provider.assert_calls(3);
    let finished = get(ctx, read(id)).await.unwrap();
    assert_eq!(finished["status"]["state"], "completed");
    assert_eq!(finished["status"]["actions"], json!([]));
    let latest = &finished["latest"];
    assert_eq!(latest["producer"]["level"], "agent_call");
    assert_eq!(latest["producer"]["call_id"], admitted["execution_id"]);
    assert_eq!(latest["result"]["parts"][0]["text"], ANSWER);
    assert_eq!(latest["result"]["effects"], json!([]));
    assert!(latest["result"].get("dispatch").is_none());
    assert_eq!(
        command(ctx, control(id, &finished["revision"], "replay"))
            .await
            .unwrap_err()["problem"]["code"],
        "conflict",
    );
    assert_eq!(
        get(ctx, read(id)).await.unwrap()["revision"],
        finished["revision"]
    );
    Box::pin(verify_checkpoint_identity(ctx, frame.clone())).await;

    // A grant can disappear between admission and the physical send.
    frame["request_id"] = json!(Uuid::new_v4());
    let queued = wire::Submit::try_from(frame).unwrap();
    let admitted = submit(other, queued.clone()).await.unwrap();
    let id = serde_json::from_value(admitted["execution_id"].clone()).unwrap();

    // Keep an observer on a quiet execution. The worker's committed state
    // change must wake it and recheck its grant before exposing any event.
    let shutdown = CancellationToken::new();
    let ready = Arc::new(tokio::sync::Notify::new());
    let (_router, _io) = crate::core::websocket::attach_with_wakeups(
        Router::new(),
        AppState {
            pool: other.pool.clone(),
            encryption: None,
            secure_cookies: false,
            shutdown: shutdown.clone(),
        },
        "https://example.invalid",
        &crate::app::realtime::POLICIES,
        vec![
            super::store::result_wakeup(),
            crate::app::signals::wakeup(),
            crate::core::websocket::Wakeup::Notice("test.ready", ready.clone()),
        ],
    );
    timeout(Duration::from_secs(5), ready.notified()).await.unwrap();
    let snapshot = get(other, read(id)).await.unwrap();
    let mut observer = observe(other, follow(id, &snapshot["cursor"])).await.unwrap();
    assert!(timeout(Duration::from_millis(50), observer.try_next()).await.is_err());
    let revoked = sqlx::query(
        "DELETE FROM public.role_privileges rp USING public.assignments a, public.privileges p
         WHERE a.user_id=$1 AND rp.role_id=a.role_id AND rp.privilege_id=p.id
           AND p.code='LLM_API_ACCESS'",
    )
    .bind(other.actor.user.id)
    .execute(other.pool)
    .await
    .unwrap();
    assert_eq!(revoked.rows_affected(), 1);
    assert_eq!(
        get(other, read(id)).await.unwrap_err()["problem"]["code"],
        "forbidden"
    );
    assert_eq!(
        submit(other, queued).await.unwrap_err()["problem"]["code"],
        "forbidden"
    );
    assert_eq!(
        command(other, control(id, &admitted["revision"], "stop"))
            .await
            .unwrap_err()["problem"]["code"],
        "forbidden",
    );
    drive(other, id).await;
    let denied = timeout(Duration::from_secs(3), observer.try_next())
        .await
        .expect("a committed transition should wake an idle observer")
        .unwrap_err();
    assert_eq!(denied["problem"]["code"], "forbidden");
    shutdown.cancel();
    provider.assert_calls(3);
    let (status, count): (String, i64) = sqlx::query_as(
        "SELECT a.status::text,count(c.id) FROM llm_inference_attempts a
         LEFT JOIN llm_calls c ON c.inference_attempt_id=a.id
         WHERE a.inference_id=$1 GROUP BY a.status",
    )
    .bind(id)
    .fetch_one(other.pool)
    .await
    .unwrap();
    assert_eq!(status, "failed");
    assert_eq!(count, 0);
}

// Exercise the facade on a persisted history without executing a tool.
// One physical attempt survived two waits, including a manual hold during
// the first wait and more than one running revision after its release.
async fn verify_checkpoint_identity(ctx: &Context<'_>, mut frame: Value) {
    use super::store::files;
    use crate::app::harness::contracts::{AIResult, Usage};

    frame["request_id"] = json!(Uuid::new_v4());
    let admission = submit(ctx, wire::Submit::try_from(frame).unwrap())
        .await
        .unwrap();
    let run = serde_json::from_value(admission["execution_id"].clone()).unwrap();
    let store = InferenceStore::new(ctx.pool.clone());
    let claim = store.claim(run).await.unwrap().unwrap();
    let first = get(ctx, read(run)).await.unwrap();
    let original = &first["status"]["attempt_id"];
    let mut tx = ctx.pool.begin().await.unwrap();
    let first_wait = Some(Uuid::new_v4());
    let resumed = Uuid::new_v4();
    for (position, state, wait) in [
        (Uuid::new_v4(), "waiting", first_wait),
        (Uuid::new_v4(), "paused", first_wait),
        (Uuid::new_v4(), "waiting", first_wait),
        (resumed, "running", None),
        (Uuid::new_v4(), "running", None),
        (Uuid::new_v4(), "waiting", Some(Uuid::new_v4())),
    ] {
        let evidence = if let Some(wait) = wait {
            let proof = json!({"waits":[{"kind":"dependency","wait_id":wait}],
                "proposals":[],"effects":[],"usage":Usage::default()});
            Some(files::write_blob(run, &proof).await.unwrap())
        } else {
            None
        };
        sqlx::query(
            "WITH next AS (UPDATE llm_inferences SET revision=revision+1 WHERE id=$1 RETURNING revision)
             INSERT INTO llm_execution_states(id,inference_id,attempt_id,revision,state,boundary,evidence)
             SELECT $2,$1,$3,revision,$4,0,$5 FROM next",
        )
        .bind(run)
        .bind(position)
        .bind(claim.lease.attempt_id)
        .bind(state)
        .bind(evidence)
        .execute(&mut *tx)
        .await
        .unwrap();
    }
    tx.commit().await.unwrap();
    let waiting = get(ctx, read(run)).await.unwrap();
    let current = &waiting["latest"]["producer"]["attempt_id"];
    assert_eq!(waiting["status"]["state"], "waiting");
    assert_ne!(original, current);
    assert_eq!(current, &json!(resumed));
    let select = |snapshot: &wire::Snapshot, action: &str, attempt: &Value| {
        let mut body = Value::from(control(run, &snapshot["revision"], action));
        body["attempt_id"] = attempt.clone();
        wire::Command::try_from(body).unwrap()
    };
    assert_eq!(
        command(ctx, select(&waiting, "pause", original))
            .await
            .unwrap_err()["problem"]["code"],
        "stale_revision"
    );
    let pause = select(&waiting, "pause", current);
    let receipt = command(ctx, pause.clone()).await.unwrap();
    assert_eq!(receipt["status"], "accepted");
    let partial = AIResult::from_prompts(PROMPT.to_owned(), String::new());
    store.finish(&claim.lease, &partial, false).await.unwrap();
    let paused = get(ctx, read(run)).await.unwrap();
    assert_eq!(paused["status"]["state"], "paused");
    assert_eq!(paused["latest"], waiting["latest"]);
    assert_eq!(command(ctx, pause).await.unwrap(), receipt);
    let queued = command(ctx, select(&paused, "resume", current))
        .await
        .unwrap();
    command(ctx, control(run, &queued["revision"], "stop"))
        .await
        .unwrap();
    let events = replay_events(ctx, run, &first["cursor"]).await;
    let producers: Vec<_> = events
        .iter()
        .filter(|frame| frame["event"]["kind"] == "result")
        .map(|frame| &frame["event"]["producer"]["attempt_id"])
        .collect();
    assert_eq!(producers, [original, current]);
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL rust_test and local HTTP"]
async fn postgres_direct_control_and_reconnect_preserve_one_billable_generation() {
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test",
    );
    let _ = rustls::crypto::ring::default_provider().install_default();
    let provider = ScriptedRig::start(
        "fixture-direct",
        vec![
            direct(
                PROMPT,
                Reply::Text(&[
                    "The sample contains three items. http://local",
                    "host:8484/files?uri=file%3A%2F%2F",
                    "b2a689ad-fcd5-46bb-93c3-fc378bb22138",
                ]),
            ),
            direct(TRUNCATED, Reply::Failed(&["First item"])),
            direct(PROMPT, Reply::Text(&[ANSWER])),
        ],
    )
    .await;
    let model_id = register_model(&pool, &provider.base_url).await;
    let state = AppState {
        pool: pool.clone(),
        encryption: Some(Arc::new(
            Encryption::from_master_key(Some("synthetic execution fixture key 01"), false).unwrap(),
        )),
        secure_cookies: false,
        shutdown: CancellationToken::new(),
    };
    let (owner, bearer) = token(&pool, "direct", false).await;
    let (_, other_bearer) = token(&pool, "other", false).await;
    let actor = Actor::authenticate(&state, &HeaderMap::new(), &bearer)
        .await
        .unwrap();
    let other = Actor::authenticate(&state, &HeaderMap::new(), &other_bearer)
        .await
        .unwrap();
    let ctx = Context {
        pool: &pool,
        actor: &actor,
        key: state.encryption.as_deref(),
    };
    let stranger = Context {
        pool: &pool,
        actor: &other,
        key: ctx.key,
    };
    let deadline = chrono::Utc::now() + chrono::Duration::minutes(10);
    let request = wire::Submit::try_from(json!({
        "version":1, "type":"submit", "request_id":Uuid::new_v4(),
        "level":"llm_call", "start":"prepared", "purpose":"sample.count",
        "content":{
            "llm":{"id":model_id}, "tools":[], "skills":[],
            "prompts":[{"kind":"current","parts":[{"kind":"text","format":"plain","text":PROMPT}]}]
        },
        "output":{"kind":"text","format":"plain"},
        "limits":{"model_calls":1,"tool_calls":0,"deadline_at":deadline,"duration_ms":3600000}
    }))
    .unwrap();
    let mut unsupported = Value::from(request.clone());
    unsupported["request_id"] = json!(Uuid::new_v4());
    unsupported["required_capabilities"] = json!(["no-such-capability"]);
    assert_eq!(
        submit(&ctx, wire::Submit::try_from(unsupported).unwrap())
            .await
            .unwrap_err()["problem"]["code"],
        "unsupported",
    );

    let mut reordered = Value::from(request.clone());
    reordered["content"]["prompts"][0]["parts"][0] =
        json!({"text":PROMPT,"format":"plain","kind":"text"});
    let reordered = wire::Submit::try_from(reordered).unwrap();
    let (first, duplicate) = tokio::join!(submit(&ctx, request.clone()), submit(&ctx, reordered));
    let admission = first.unwrap();
    assert_eq!(admission, duplicate.unwrap());
    assert_eq!(admission.request_id(), request.request_id());
    assert_eq!(admission["state"], "prepared");
    let id: Uuid = serde_json::from_value(admission["execution_id"].clone()).unwrap();
    let mut changed = Value::from(request.clone());
    changed["content"]["prompts"][0]["parts"][0]["text"] = json!("Another request.");
    assert_eq!(
        submit(&ctx, wire::Submit::try_from(changed).unwrap())
            .await
            .unwrap_err()["problem"]["code"],
        "conflict",
    );
    drive(&ctx, id).await;
    let ready = get(&ctx, read(id)).await.unwrap();
    assert_eq!(ready["status"]["state"], "prepared");
    assert!(ready.get("latest").is_none());
    provider.assert_calls(0);
    let hidden = get(&stranger, read(id)).await.unwrap_err();
    assert!(matches!(
        hidden["problem"]["code"].as_str(),
        Some("forbidden" | "not_found")
    ));
    assert!(hidden.get("execution_id").is_none() && hidden.get("current_revision").is_none());
    assert!(
        observe(&stranger, follow(id, &ready["cursor"]))
            .await
            .is_err()
    );

    let fabricated = wire::Respond::try_from(json!({
        "version":1,"type":"respond","request_id":Uuid::new_v4(),"execution_id":id,
        "expected_revision":ready["revision"],"wait_id":Uuid::new_v4(),
        "answer":{"kind":"approval","decision":"approve"}
    }))
    .unwrap();
    let rejection = respond(&ctx, fabricated).await.unwrap_err();
    assert!(matches!(
        rejection["problem"]["code"].as_str(),
        Some("wait_closed" | "unsupported")
    ));
    let start = control(id, &ready["revision"], "start");
    assert!(command(&stranger, start.clone()).await.is_err());
    let (a, b) = tokio::join!(command(&ctx, start.clone()), command(&ctx, start.clone()));
    let started = a.unwrap();
    assert_eq!(started, b.unwrap());
    assert_eq!(started["status"], "accepted");
    let mut changed = Value::from(start.clone());
    changed["action"] = json!("stop");
    assert_eq!(
        command(&ctx, wire::Command::try_from(changed).unwrap())
            .await
            .unwrap_err()["problem"]["code"],
        "conflict",
    );
    let watch = follow(id, &ready["cursor"]);
    let mut stream = observe(&ctx, watch.clone()).await.unwrap();
    let first_text = async {
        while let Some(frame) = stream.try_next().await.unwrap() {
            assert_eq!(frame.request_id(), watch.request_id());
            if frame["event"]["message"]["kind"] == "text" {
                return frame;
            }
        }
        panic!("no text was observable");
    };
    let (frame, (), ()) = tokio::join!(
        timeout(Duration::from_secs(15), first_text),
        drive(&ctx, id),
        drive(&ctx, id)
    );
    let frame = frame.unwrap();
    drop(stream);
    provider.assert_calls(1);

    let finished = get(&ctx, read(id)).await.unwrap();
    assert_eq!(finished["status"]["state"], "completed");
    let result = &finished["latest"]["result"];
    assert_eq!(result["outcome"], "completed");
    let expected = format!("{ANSWER} file://b2a689ad-fcd5-46bb-93c3-fc378bb22138");
    assert_eq!(result["parts"][0]["text"], expected);
    assert_eq!(finished["blocks"][0]["text"], expected);
    assert_eq!(result["model_id"], model_id);
    assert!(result.get("dispatch").is_none());
    assert_eq!(result["effects"], json!([]));
    assert_eq!(finished["usage"]["model_calls"], 1);
    assert_eq!(finished["usage"]["tool_calls"], 0);
    assert_eq!(finished["usage"]["input_tokens"], 7);
    assert_eq!(finished["usage"]["output_tokens"], 3);
    assert!(!finished.to_string().contains("synthetic-provider-only"));
    assert!(!finished.to_string().contains(PROMPT));
    assert!(!finished.to_string().contains("/data/runs"));
    verify_reconnect(&ctx, id, &ready["cursor"], &frame, &finished).await;
    provider.assert_calls(1);
    assert_eq!(submit(&ctx, request.clone()).await.unwrap(), admission);
    assert_eq!(command(&ctx, start.clone()).await.unwrap(), started);
    assert_eq!(
        command(&ctx, control(id, &started["revision"], "pause"))
            .await
            .unwrap_err()["problem"]["code"],
        "stale_revision",
    );

    // Replaying is a separate intention. Stopping before claim cannot produce
    // a second billable call, even if a stale worker polls that successor.
    let replay = control(id, &finished["revision"], "replay");
    let receipt = command(&ctx, replay.clone()).await.unwrap();
    assert_eq!(receipt, command(&ctx, replay).await.unwrap());
    let next: Uuid = serde_json::from_value(receipt["successor_id"].clone()).unwrap();
    assert_ne!(id, next);
    // The longer relative duration cannot extend the caller's absolute limit.
    let bounded: bool = sqlx::query_scalar(
        "SELECT deadline_at IS NOT DISTINCT FROM $2 FROM llm_inferences WHERE id=$1",
    )
    .bind(next)
    .bind(deadline)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(bounded);
    let queued = get(&ctx, read(next)).await.unwrap();
    assert_eq!(queued["status"]["state"], "queued");
    assert!(observe(&ctx, follow(next, &frame["cursor"])).await.is_err());
    command(&ctx, control(next, &queued["revision"], "stop"))
        .await
        .unwrap();
    drive(&ctx, next).await;
    let cancelled = get(&ctx, read(next)).await.unwrap();
    assert_eq!(cancelled["status"]["state"], "cancelled");
    assert!(cancelled.get("latest").is_none());
    assert_eq!(
        get(&ctx, read(id)).await.unwrap()["latest"],
        finished["latest"]
    );
    verify_billing_and_corruption(&ctx, id).await;
    #[cfg(target_os = "linux")]
    verify_retained_conclusion(&ctx, id, &finished).await;
    provider.assert_calls(1);
    Box::pin(verify_incomplete_answer(&ctx, &request, &provider)).await;
    Box::pin(verify_direct_harness(&ctx, &stranger, &request, &provider)).await;

    // Recheck authentication before returning a receipt and before sending
    // an already queued call on behalf of a revoked API token.
    let mut pending = Value::from(request.clone());
    pending["request_id"] = json!(Uuid::new_v4());
    pending["start"] = json!("immediate");
    let queued = submit(&ctx, wire::Submit::try_from(pending).unwrap())
        .await
        .unwrap();
    sqlx::query("UPDATE user_tokens SET enabled=false WHERE user_id=$1")
        .bind(owner)
        .execute(&pool)
        .await
        .unwrap();
    assert!(get(&ctx, read(id)).await.is_err());
    assert!(submit(&ctx, request).await.is_err());
    assert!(command(&ctx, start).await.is_err());
    let pending = serde_json::from_value(queued["execution_id"].clone()).unwrap();
    drive(&ctx, pending).await;
    provider.assert_calls(3);
    let state: String = sqlx::query_scalar("SELECT status::text FROM llm_inferences WHERE id=$1")
        .bind(pending)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(state, "failed");
    provider.finish().await.unwrap();
}
