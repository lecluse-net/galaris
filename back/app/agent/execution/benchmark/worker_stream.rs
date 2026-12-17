//! Count SQLx executions in the actual Rig worker and live observation path.
//! Only the provider is simulated. Never collect statement bodies or bindings.
use std::{
    convert::Infallible,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use axum::{Json, Router, body::Body, http::HeaderMap, routing::post};
use futures_util::TryStreamExt;
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::{sync::Semaphore, task::JoinSet};
use tokio_util::sync::CancellationToken;
use tracing::{Event, Subscriber, field::Visit};
use tracing_subscriber::{Layer, layer::Context as TraceContext, prelude::*};
use uuid::Uuid;

use super::super::{Context, get, observe, submit, tests::serve_model, wire};
use crate::{
    app::llm::{inference_router::ownership_tests::token, store::InferenceStore, worker},
    core::{http::AppState, params::crypto::Encryption, user::Actor},
};

#[derive(Clone, Copy, Default, Debug)]
struct Counts {
    statements: usize,
    renewals: usize,
    writes: usize,
}

impl Visit for Counts {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        if field.name() != "summary" {
            return;
        }
        let summary = format!("{value:?}").to_ascii_lowercase();
        let summary = summary.trim_start_matches('"');
        self.statements += 1;
        if summary.starts_with("update llm_inference_attempts set lease_expires_at")
            || summary.starts_with("update llm_provider_permits ")
        {
            self.renewals += 1;
        } else if matches!(
            summary.split_whitespace().next(),
            Some("update" | "insert" | "delete" | "merge" | "notify" | "copy")
        ) {
            self.writes += 1;
        }
    }
}

#[derive(Clone, Default)]
struct Traffic(Arc<Mutex<Counts>>);

impl<S: Subscriber> Layer<S> for Traffic {
    fn on_event(&self, event: &Event<'_>, _: TraceContext<'_, S>) {
        if event.metadata().target() == "sqlx::query" {
            event.record(&mut *self.0.lock().unwrap());
        }
    }
}

fn bursts(answer: &str, parts: usize) -> Vec<String> {
    let mut groups = vec![String::new(); 10];
    for (i, chunk) in answer
        .as_bytes()
        .chunks_exact(answer.len() / parts)
        .enumerate()
    {
        let data = json!({"id":"fixture","object":"chat.completion.chunk","created":1,
            "model":"fixture-direct","choices":[{"index":0,
            "delta":{"role":"assistant","content":std::str::from_utf8(chunk).unwrap()},
            "finish_reason":null}]});
        groups[i * 10 / parts].push_str(&format!("data: {data}\n\n"));
    }
    groups
}

async fn measure(ctx: &Context<'_>, traffic: Traffic, parts: usize) {
    let answer: String = (0..10_000).map(|i| format!("item-{i:04}.")).collect();
    let mut servers = JoinSet::new();
    let source = Arc::new(Mutex::new(Some(bursts(&answer, parts))));
    let release = Arc::new(Semaphore::new(0));
    let gate = release.clone();
    let counter = traffic.clone();
    let app = Router::new().route("/v1/chat/completions", post(move |Json(body): Json<Value>| {
        assert_eq!(body["stream"], true);
        let groups = source.lock().unwrap().take().expect("a single generation");
        let gate = gate.clone();
        let counter = counter.clone();
        async move {
            let stream = async_stream::stream! {
                let start = tokio::time::Instant::now();
                *counter.0.lock().unwrap() = Counts::default();
                for (i, group) in groups.into_iter().enumerate() {
                    tokio::time::sleep_until(start + Duration::from_millis(i as u64 * 40)).await;
                    yield Ok::<_,Infallible>(group);
                }
                // Exclude the necessary settlement transaction from the stream sample.
                gate.acquire().await.unwrap().forget();
                let end = json!({"id":"fixture","object":"chat.completion.chunk","created":1,
                    "model":"fixture-direct","choices":[{"index":0,"delta":{},"finish_reason":"stop"}],
                    "usage":{"prompt_tokens":7,"completion_tokens":3,"total_tokens":10}});
                yield Ok(format!("data: {end}\n\ndata: [DONE]\n\n"));
            };
            ([("content-type","text/event-stream")], Body::from_stream(stream))
        }
    }));
    let model = serve_model(ctx.pool, &mut servers, app).await;
    let request = wire::Submit::try_from(json!({
        "version":1,"type":"submit","request_id":Uuid::new_v4(),
        "level":"llm_call","start":"immediate","purpose":"sample.monitor",
        "content":{"llm":{"id":model},"tools":[],"skills":[],
            "prompts":[{"kind":"current","parts":[{"kind":"text","format":"plain","text":"List the synthetic items."}]}]},
        "output":{"kind":"text","format":"plain"},"limits":{"model_calls":1,"tool_calls":0}
    })).unwrap();
    let run = submit(ctx, request).await.unwrap()["execution_id"].clone();
    let ready = get(
        ctx,
        wire::Get::try_from(json!({"version":1,"type":"get",
        "request_id":Uuid::new_v4(),"execution_id":run}))
        .unwrap(),
    )
    .await
    .unwrap();
    let mut events = observe(
        ctx,
        wire::Observe::try_from(json!({"version":1,"type":"observe",
        "request_id":Uuid::new_v4(),"execution_id":run,"after":ready["cursor"]}))
        .unwrap(),
    )
    .await
    .unwrap();
    let started = Instant::now();
    let observe_live = async {
        let mut text = String::new();
        let mut conclusions = 0;
        let mut measured = false;
        while let Some(frame) = events.try_next().await.unwrap() {
            let event = &frame["event"];
            if event["kind"] == "result" {
                conclusions += 1;
                assert_eq!(event["result"]["outcome"], "completed");
                assert_eq!(event["result"]["usage"]["model_calls"], 1);
            } else if event["message"]["kind"] == "text" {
                let message = &event["message"];
                if message["mode"] == "snapshot" {
                    text.clear();
                }
                text.push_str(message["text"].as_str().unwrap());
                // Rig may finish the block with a final snapshot of the same
                // text after the provider has received permission to settle.
                if !measured && text.len() == answer.len() {
                    assert!(text == answer);
                    measured = true;
                    let stats = *traffic.0.lock().unwrap();
                    let seconds = started.elapsed().as_secs() as usize + 1;
                    println!("worker parts={parts} bytes={} {stats:?}", text.len());
                    // Bound periodic lease, authorization and observer work by
                    // elapsed time, independently of the provider fragment count.
                    assert_eq!(stats.writes, 0);
                    assert!(stats.renewals <= 2 * seconds);
                    assert!(stats.statements <= 64 * seconds);
                    release.add_permits(1);
                }
            }
        }
        assert!(measured);
        assert!(text == answer);
        assert_eq!(conclusions, 1);
    };
    let store = InferenceStore::new(ctx.pool.clone());
    let cancel = CancellationToken::new();
    let drive = worker::execute(
        serde_json::from_value(run).unwrap(),
        &store,
        ctx.pool,
        ctx.key,
        &cancel,
    );
    let ((), result) = tokio::join!(observe_live, Box::pin(drive));
    result.unwrap();
    servers.shutdown().await;
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires disposable synchronized PostgreSQL and a local provider"]
async fn postgres_worker_sql_traffic_is_independent_of_fragment_count() {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let traffic = Traffic::default();
    let _guard =
        tracing::subscriber::set_default(tracing_subscriber::registry().with(traffic.clone()));
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    let name: String = sqlx::query_scalar("SELECT current_database()")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(name, "rust_test");
    assert!(
        traffic.0.lock().unwrap().statements > 0,
        "missing SQLx counters"
    );
    let state = AppState {
        pool: pool.clone(),
        encryption: Some(Arc::new(
            Encryption::from_master_key(Some("synthetic execution fixture key 01"), false).unwrap(),
        )),
        secure_cookies: false,
        shutdown: CancellationToken::new(),
    };
    let (_, bearer) = token(&pool, "stream-traffic", false).await;
    let actor = Actor::authenticate(&state, &HeaderMap::new(), &bearer)
        .await
        .unwrap();
    let ctx = Context {
        pool: &pool,
        actor: &actor,
        key: state.encryption.as_deref(),
    };
    for parts in [10, 10_000] {
        tokio::time::timeout(
            Duration::from_secs(30),
            Box::pin(measure(&ctx, traffic.clone(), parts)),
        )
        .await
        .expect("stream must arrive before settlement");
    }
}
