use std::{
    panic::{AssertUnwindSafe, resume_unwind},
    sync::atomic::{AtomicUsize, Ordering},
};

use futures_util::FutureExt;

use super::*;

#[path = "responses_sse/codex.rs"]
mod codex;

struct ProviderState {
    count: AtomicUsize,
    release: Semaphore,
}

async fn stream_responses(
    State(state): State<Arc<ProviderState>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    assert_eq!(
        headers[header::AUTHORIZATION],
        "Bearer synthetic-native-sse-key"
    );
    assert_eq!(body["model"], "gpt-4.1-mini");
    assert_eq!(body["stream"], true);
    assert_eq!(body["max_output_tokens"], 64);
    assert_eq!(body["store"], false);
    respond_fixture(state, body, "gpt-4.1-mini".into())
}

fn respond_fixture(state: Arc<ProviderState>, body: Value, model: String) -> Response {
    state.count.fetch_add(1, Ordering::SeqCst);
    let input = body["input"].to_string();
    if input.contains("overload") {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            [(header::SET_COOKIE, "never-forward-provider-cookie=secret")],
            Json(json!({"error":{"message":"never-forward-provider-message"}})),
        )
            .into_response();
    }
    let case = [
        "complete",
        "limited",
        "truncated",
        "duplicate",
        "stopped",
        "cancelled",
        "proposal",
        "unoffered",
        "rewritten",
        "missing-field",
        "suffix",
        "item-only",
        "contradiction",
        "typed-json",
        "invalid-json",
    ]
    .into_iter()
    .find(|case| input.contains(case))
    .unwrap();
    let id = format!("resp_native_{case}");
    let item_id = format!("msg_native_{case}");
    let stream = async_stream::stream! {
        let item = |value: &str, status: &str| json!({
            "type":"message","id":item_id,"role":"assistant","status":status,
            "content":[{"type":"output_text","text":value,"annotations":[]}],
        });
        let envelope = |status: &str, output: Value| json!({
            "object":"response","id":id,"model":model,"created_at":101,
            "status":status,"error":null,"output":output,
        });
        let frame = |kind, sequence, fields: Value| {
            let mut fields = fields.as_object().unwrap().clone();
            fields.insert("type".into(), json!(kind));
            fields.insert("sequence_number".into(), json!(sequence));
            Event::default().event(kind).data(json!(fields).to_string())
        };
        yield Ok::<_,std::convert::Infallible>(frame("response.created", 0, json!({"response":envelope("in_progress",json!([]))})));
        if matches!(case,"proposal"|"unoffered"|"rewritten"|"missing-field"|"suffix"|"item-only"|"contradiction"){
            let mut invocation=json!({"type":"function_call","id":item_id,"status":"in_progress",
                "call_id":"call_synthetic","name":if case=="unoffered"{"contact_create"}else{"team_list"},"arguments":""});
            yield Ok(frame("response.output_item.added",1,json!({"output_index":0,"item":invocation})));
            if case!="item-only"{
                let part=match case{"suffix"=>"{","contradiction"=>"[",_=>"{}"};
                yield Ok(frame("response.function_call_arguments.delta",2,json!({"output_index":0,"item_id":item_id,"delta":part})));
                yield Ok(frame("response.function_call_arguments.done",3,json!({"output_index":0,"item_id":item_id,"arguments":"{}"})));
            }
            invocation["arguments"]=json!("{}");
            invocation["status"]=json!("completed");
            yield Ok(frame("response.output_item.done",4,json!({"output_index":0,"item":invocation})));
            if case=="rewritten"{invocation["call_id"]=json!("call_changed");}
            let mut terminal=envelope("completed",json!([invocation]));
            terminal["usage"]=json!({"input_tokens":13,"output_tokens":6,"total_tokens":19});
            yield Ok(frame("response.completed",5,json!({"response":terminal})));
            return;
        }
        let mut started = item("", "in_progress");
        let text=match case{"typed-json"=>r#"{"value":12}"#,"invalid-json"=>r#"["not-an-object"]"#,_=>"Texte natif"};
        started["content"] = json!([]);
        yield Ok(frame("response.output_item.added", 1, json!({"output_index":0,"item":started})));
        yield Ok(frame("response.content_part.added", 2, json!({"output_index":0,"content_index":0,"item_id":item_id,
            "part":{"type":"output_text","text":"","annotations":[]}})));
        yield Ok(frame("response.output_text.delta", 3, json!({"output_index":0,"content_index":0,"item_id":item_id,
            "delta":text})));
        if matches!(case, "complete" | "stopped" | "cancelled") {
            state.release.acquire().await.unwrap().forget();
        }
        if case == "truncated" { return; }
        let limited = case == "limited";
        let status = if limited { "incomplete" } else { "completed" };
        yield Ok(frame("response.output_text.done", 4, json!({"output_index":0,"content_index":0,"item_id":item_id,
            "text":text})));
        yield Ok(frame("response.output_item.done", 5, json!({"output_index":0,"item":item(text,status)})));
        let mut finish = envelope(status,json!([item(text,status)]));
        finish["usage"] = json!({"input_tokens":13,"output_tokens":6,"total_tokens":19,
            "input_tokens_details":{"cached_tokens":2},"output_tokens_details":{"reasoning_tokens":0}});
        finish["incomplete_details"] = if limited { json!({"reason":"max_output_tokens"}) } else { Value::Null };
        let terminal = if limited { "response.incomplete" } else { "response.completed" };
        yield Ok(frame(terminal, 6, json!({"response":finish})));
        if case == "duplicate" {
            yield Ok(frame(terminal, 7, json!({"response":finish})));
        }
    };
    Sse::new(stream).into_response()
}

async fn event(response: &mut reqwest::Response, buffer: &mut Vec<u8>) -> Option<(String, Value)> {
    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            if let Some(end) = buffer.windows(2).position(|bytes| bytes == b"\n\n") {
                let frame = buffer.drain(..end + 2).collect::<Vec<_>>();
                let frame = std::str::from_utf8(&frame).unwrap();
                let kind = frame
                    .lines()
                    .find_map(|line| line.strip_prefix("event: "))?
                    .to_owned();
                let data = frame.lines().find_map(|line| line.strip_prefix("data: "))?;
                return Some((kind, serde_json::from_str(data).unwrap()));
            }
            buffer.extend(response.chunk().await.unwrap()?);
        }
    })
    .await
    .expect("Responses stream did not make progress")
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL rust_test and local HTTP"]
async fn postgres_responses_sse_relays_native_identity_once_and_preserves_partial_journal() {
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
    let (_, owner) = token(&pool, "native-sse", false).await;
    let state = Arc::new(ProviderState {
        count: AtomicUsize::new(0),
        release: Semaphore::new(0),
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let provider_app = Router::new()
        .route("/v1/responses", post(stream_responses))
        .with_state(state.clone());
    let mock = tokio::spawn(async move { axum::serve(listener, provider_app).await.unwrap() });
    let fixture = Uuid::new_v4().simple().to_string();
    let code = format!("native-sse-{fixture}");
    let provider: i32 = sqlx::query_scalar(
        "INSERT INTO public.llm_providers(name,catalog_code,base_url,api_key)
         VALUES($1,'openai-api',$2,'synthetic-native-sse-key') RETURNING id",
    )
    .bind(format!("Synthetic SSE {fixture}"))
    .bind(endpoint)
    .fetch_one(&pool)
    .await
    .unwrap();
    let result = AssertUnwindSafe(check_sse(&pool, &owner, &code, provider, state))
        .catch_unwind()
        .await;
    let cleanup =
        sqlx::query("UPDATE public.llm_providers SET deleted_at=clock_timestamp() WHERE id=$1")
            .bind(provider)
            .execute(&pool)
            .await;
    mock.abort();
    if let Err(panic) = result {
        if let Err(error) = cleanup {
            tracing::error!(%error,"Unable to release Responses mock connection");
        }
        resume_unwind(panic);
    }
    cleanup.unwrap();
}

async fn check_sse(
    pool: &PgPool,
    owner: &str,
    code: &str,
    provider: i32,
    state: Arc<ProviderState>,
) {
    sqlx::query(
        "INSERT INTO public.llms(llm_provider_id,code,llm_name,label,service_capabilities)
         VALUES($1,$2,'gpt-4.1-mini',$2,'[\"chat\"]')",
    )
    .bind(provider)
    .bind(code)
    .execute(pool)
    .await
    .unwrap();
    let shutdown = CancellationToken::new();
    let app_state = AppState {
        pool: pool.clone(),
        encryption: None,
        secure_cookies: false,
        shutdown: shutdown.clone(),
    };
    let worker = tokio::spawn(worker::serve(pool.clone(), None, shutdown.clone()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let root = format!("http://{}/api/llm/openai", listener.local_addr().unwrap());
    let app = crate::app::inference::inference_router::routes().with_state(app_state);
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = crate::app::llm::provider_resources::client().unwrap();
    let request = |case: &'static str| {
        client
            .post(format!("{root}/responses"))
            .bearer_auth(owner)
            .json(&json!({"model":code,"input":case,"max_output_tokens":64,"stream":true}))
            .send()
    };
    for (case, expected, journal_status) in [
        ("complete", Some("response.completed"), "completed"),
        ("limited", Some("response.incomplete"), "completed"),
        ("truncated", Some("error"), "failed"),
        ("duplicate", Some("error"), "failed"),
        ("stopped", Some("error"), "cancelled"),
        ("cancelled", None, "cancelled"),
    ] {
        let mut response = request(case).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{case}");
        assert!(
            response.headers()[header::CONTENT_TYPE]
                .to_str()
                .unwrap()
                .starts_with("text/event-stream")
        );
        let call = Uuid::parse_str(
            response.headers()["x-galaris-llm-call-id"]
                .to_str()
                .unwrap(),
        )
        .unwrap();
        let inference = response.headers()["x-galaris-inference-id"]
            .to_str()
            .unwrap()
            .to_owned();
        let mut buffer = vec![];
        for kind in [
            "response.created",
            "response.output_item.added",
            "response.content_part.added",
            "response.output_text.delta",
        ] {
            let (name, data) = event(&mut response, &mut buffer).await.unwrap();
            assert_eq!(name, kind);
            assert_eq!(data["type"], kind);
            if kind == "response.created" {
                assert_eq!(data["response"]["id"], format!("resp_native_{case}"));
            }
            if kind == "response.output_text.delta" {
                assert_eq!(data["item_id"], format!("msg_native_{case}"));
                assert_eq!(data["delta"], "Texte natif");
            }
        }
        let run = Uuid::parse_str(&inference).unwrap();
        let (attempt, compact): (Uuid, bool) = sqlx::query_as(
            "SELECT inference_attempt_id, NOT EXISTS (
               SELECT FROM public.llm_call_events WHERE call_id=$1 AND payload->>'kind'='responses_frame'
             ) FROM public.llm_calls WHERE id=$1",
        )
        .bind(call)
        .fetch_one(pool)
        .await
        .unwrap();
        assert!(compact);
        let store = crate::app::inference::store::InferenceStore::new(pool.clone());
        let saved = store.read_native_responses_frames(run, attempt, 0, 4).await.unwrap();
        assert_eq!(saved.frames.len(), 4);
        assert_eq!(saved.frames[3].1, call);
        assert_eq!(saved.frames[3].2["delta"], "Texte natif");
        if case == "complete" {
            for (after, limit) in [(-1, 501), (0, 0), (0, -1)] {
                assert!(matches!(
                    store.read_native_responses_frames(run, attempt, after, limit).await,
                    Err(crate::app::inference::store::StoreError::InvalidRequest(_))
                ));
            }
            let wide = store.read_native_responses_frames(run, attempt, 0, i64::MAX).await.unwrap();
            assert_eq!(wide.frames, saved.frames);
            assert!(!wide.ended && wide.terminal.is_none());
            assert!(
                sqlx::query_scalar::<_, bool>(
                    "SELECT status='running' AND upstream_request_id IS NULL AND first_output_at IS NULL
                     FROM public.llm_calls WHERE id=$1",
                )
                .bind(call)
                .fetch_one(pool)
                .await
                .unwrap()
            );
            state.release.add_permits(1);
        } else if case == "stopped" {
            let stop = client
                .post(format!("{root}/inferences/{inference}/commands"))
                .bearer_auth(owner)
                .json(&json!({"action":"stop"}))
                .send()
                .await
                .unwrap();
            assert_eq!(stop.status(), StatusCode::OK);
            assert!(store.read_native_responses_frames(run, attempt, 0, 4).await.unwrap().frames.is_empty());
        }
        if let Some(expected) = expected {
            let mut terminals = vec![];
            while let Some((kind, data)) = event(&mut response, &mut buffer).await {
                if case == "stopped" {
                    assert_eq!(kind, "error", "no provider frames after stop");
                }
                if matches!(
                    kind.as_str(),
                    "response.completed" | "response.incomplete" | "error"
                ) {
                    if kind != "error" {
                        assert_eq!(data["response"]["id"], format!("resp_native_{case}"));
                        assert_eq!(data["response"]["usage"]["total_tokens"], 19);
                    }
                    terminals.push(kind);
                }
            }
            assert_eq!(terminals, [expected]);
        }
        drop(response);
        tokio::time::timeout(Duration::from_secs(6), async {
            loop {
                let row:(String,Option<String>,String,i32,i32,bool,bool) = sqlx::query_as(
                    "SELECT status,upstream_request_id,response_text,input_tokens,output_tokens,stream,
                       first_output_at IS NOT NULL FROM public.llm_calls WHERE id=$1",
                ).bind(call).fetch_one(pool).await.unwrap();
                if row.0 != "running" {
                    assert_eq!(row.0,journal_status,"{case}");
                    assert!(row.5);
                    assert_eq!(row.1,Some(format!("resp_native_{case}")));
                    assert!(row.6, "first output lost on {case}");
                    if journal_status == "completed" {
                        assert!(row.2.is_empty());
                        let mut tx = pool.begin().await.unwrap();
                        use crate::app::inference::store::observation::physical_results;
                        let mut receipts = physical_results(&mut tx, run, &[call]).await.unwrap();
                        assert!(physical_results(&mut tx, Uuid::new_v4(), &[call]).await.is_err());
                        tx.commit().await.unwrap();
                        let (id, _, receipt) = receipts.pop().unwrap().read().await.unwrap();
                        assert_eq!(id, call);
                        assert_eq!(receipt["result"], "Texte natif");
                        assert_eq!((row.3,row.4),(13,6));
                    }
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }).await.unwrap();
        let replay = client
            .post(format!("{root}/inferences/{inference}/commands"))
            .bearer_auth(owner)
            .json(&json!({"action":"replay"}))
            .send()
            .await
            .unwrap();
        assert_eq!(
            replay.status(),
            StatusCode::CONFLICT,
            "client must start a distinct request, not replay this stream"
        );
    }
    let error = request("overload").await.unwrap();
    assert_eq!(error.status(), StatusCode::TOO_MANY_REQUESTS);
    assert!(!error.headers().contains_key(header::SET_COOKIE));
    assert!(
        !error
            .text()
            .await
            .unwrap()
            .contains("never-forward-provider-message")
    );
    assert_eq!(state.count.load(Ordering::SeqCst), 7);
    for case in [
        "proposal",
        "unoffered",
        "rewritten",
        "missing-field",
        "suffix",
        "item-only",
        "contradiction",
    ] {
        let parameters = if case == "missing-field" {
            json!({"type":"object","properties":{"label":{"type":"string"}},"required":["label"],"additionalProperties":false})
        } else {
            json!({"type":"object","properties":{},"additionalProperties":false})
        };
        let mut request = json!({"model":code,"input":case,"max_output_tokens":64,"stream":true,
            "tools":[{"type":"function","name":"team_list","strict":true,"parameters":parameters}]});
        if case == "proposal" {
            request["text"] = json!({"format":{"type":"json_object"}});
        }
        let mut response = client
            .post(format!("{root}/responses"))
            .bearer_auth(owner)
            .json(&request)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let mut buffer = vec![];
        let mut events = vec![];
        let mut arguments = String::new();
        let mut sequence = None;
        while let Some((kind, value)) = event(&mut response, &mut buffer).await {
            assert!(!value.to_string().contains("contact_create"));
            if let Some(number) = value["sequence_number"].as_u64() {
                assert!(sequence.is_none_or(|old| number > old));
                sequence = Some(number);
            }
            if kind == "response.function_call_arguments.delta" {
                arguments.push_str(value["delta"].as_str().unwrap());
            }
            if kind == "response.completed" {
                assert_eq!(value["response"]["output"][0]["call_id"], "call_synthetic");
            }
            events.push(kind);
        }
        if matches!(case, "suffix" | "item-only") {
            assert_eq!(arguments, "{}");
            assert_eq!(events.last().unwrap(), "response.completed");
            assert_eq!(sequence, Some(6));
        } else if case == "proposal" {
            assert_eq!(
                events,
                [
                    "response.created",
                    "response.output_item.added",
                    "response.function_call_arguments.delta",
                    "response.function_call_arguments.done",
                    "response.output_item.done",
                    "response.completed"
                ]
            );
        } else {
            assert_eq!(events, ["response.created", "error"], "{case}");
        }
    }
    for (case, status) in [
        ("typed-json", StatusCode::OK),
        ("invalid-json", StatusCode::BAD_GATEWAY),
    ] {
        let mut request = json!({"model":code,"input":case,"max_output_tokens":64,"stream":true,
            "text":{"format":{"type":"json_object"}}});
        if case == "invalid-json" {
            request["tools"] = json!([{"type":"function","name":"team_list","strict":true,
                "parameters":{"type":"object","properties":{},"additionalProperties":false}}]);
        }
        let response = client
            .post(format!("{root}/responses"))
            .bearer_auth(owner)
            .json(&request)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), status, "{case}");
        let call: Uuid = response.headers()["x-galaris-llm-call-id"]
            .to_str()
            .unwrap()
            .parse()
            .unwrap();
        let text = response.text().await.unwrap();
        assert_eq!(text.contains("response.completed"), case == "typed-json");
        assert!(!text.contains("not-an-object"));
        let leaked:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM public.llm_call_events WHERE call_id=$1 AND payload::text LIKE '%not-an-object%')")
            .bind(call).fetch_one(pool).await.unwrap();
        assert!(!leaked);
    }
    shutdown.cancel();
    worker.await.unwrap();
    server.abort();
}
