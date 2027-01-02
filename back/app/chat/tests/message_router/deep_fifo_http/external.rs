use super::*;
use crate::app::chat::execution_port::execution::{self as facade, wire};

fn snapshot(run: Uuid) -> wire::Get {
    wire::Get::try_from(json!({
        "version":1,"type":"get","request_id":Uuid::new_v4(),"execution_id":run
    }))
    .unwrap()
}

async fn break_input_reference(pool: &PgPool, run: Uuid) {
    let updated = sqlx::query(
        "UPDATE public.llm_inferences SET request=jsonb_set(request,'{run_file}',to_jsonb(repeat('0',64)))
         WHERE id=$1 AND request ? 'run_file'",
    )
    .bind(run)
    .execute(pool)
    .await
    .unwrap();
    assert_eq!(updated.rows_affected(), 1);
}

async fn storage_failure(pool: &PgPool, run: Uuid, sent: bool) {
    let row: (String, String, String, bool) = sqlx::query_as(
        "SELECT i.status,t.status,t.result#>>'{metadata,problem_code}', d.inference_admission ? 'sent'
         FROM public.llm_inferences i JOIN public.llm_inference_attempts t
           ON t.inference_id=i.id AND t.number=i.generation
         JOIN public.deep_submissions d ON d.id=(i.request->>'run_id')::uuid
         WHERE i.id=$1 AND d.state='failed' AND d.response_message_id IS NULL
           AND d.lease_token IS NULL AND d.lease_until IS NULL",
    )
    .bind(run)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(
        row,
        ("failed".into(), "failed".into(), "storage".into(), sent)
    );
}

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL integration database after DbAdmin"]
async fn postgres_chat_external_deep_rechecks_history_and_rejects_late_answers() {
    crate::core::tls::install_default();
    let pool = test_pool().await;
    let upstream = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", upstream.local_addr().unwrap());
    let prompts = Arc::new(Mutex::new(Vec::new()));
    let release = Arc::new(Notify::new());
    let (control, mut grants) = tokio::sync::mpsc::unbounded_channel::<(String, String)>();
    let app = Router::new()
        .route("/v1/chat/completions", post(completion))
        .route("/v1/galaris/capabilities",axum::routing::get(||async{Json(json!({
            "authorization_protocol":"galaris.runtime-authorization/v1","resumable_runs":true,
            "deep_sessions":true,"run_scoped_llm":true
        }))}))
        .route("/model/v1/chat/completions",post(model))
        .with_state((prompts.clone(), release.clone(), control));
    let provider = tokio::spawn(async move { axum::serve(upstream, app).await.unwrap() });
    let Chat {
        agent,
        role,
        encryption,
        shutdown,
        bearer,
        messages,
        deep,
        server,
    } = setup(pool.clone(), &url).await;
    let app_state = AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: Some(encryption.clone()),
        shutdown: shutdown.clone(),
    };
    let actor =
        crate::core::user::Actor::authenticate(&app_state, &axum::http::HeaderMap::new(), &bearer)
            .await
            .unwrap();
    let ctx = facade::Context {
        pool: &pool,
        actor: &actor,
        key: Some(&encryption),
    };
    let id = Uuid::new_v4();
    let provider_id:i32=sqlx::query_scalar("INSERT INTO llm_providers(name,provider_type,base_url,api_key) VALUES($1,'openai_compatible',$2,'synthetic-api-key') RETURNING id")
        .bind(format!("Synthetic Deep {id}")).bind(url.replace("/v1","/model/v1")).fetch_one(&pool).await.unwrap();
    sqlx::query("INSERT INTO llms(llm_provider_id,code,llm_name,label,service_capabilities,cost_per_input_token,cost_per_output_token,pricing_updated_at)
        VALUES($1,'synthetic-deep','synthetic-deep-model','Deep','[\"chat\"]',0.001,0.002,now())")
        .bind(provider_id).execute(&pool).await.unwrap();
    let inference = tokio::spawn(crate::app::inference::worker::serve(
        pool.clone(),
        Some(encryption.clone()),
        shutdown.clone(),
    ));
    sqlx::query("INSERT INTO public.harnesses(id,name,provider_code,driver_code,enabled,model,base_url,capabilities)
        VALUES($1,$2,'openai_messages','openai_messages',true,'synthetic-deep',$3,'[\"execute\",\"streaming\"]')")
        .bind(id).bind(format!("Synthetic {id}")).bind(url).execute(&pool).await.unwrap();
    sqlx::query("UPDATE public.agents SET agent_driver='openai_messages',work_harness_id=$2,profile_id=NULL,
        first_name='PrivateFirst',last_name='PrivateLast',job_title='PrivatePosition',
        personality='Synthetic personality',job_description='Synthetic description' WHERE id=$1")
        .bind(agent).bind(id).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO public.agent_harnesses(id,agent_id,harness_id,provider_code,lifecycle_status,revision)
        VALUES($1,$2,$3,'openai_messages','ready',1)")
        .bind(Uuid::new_v4()).bind(agent).bind(id).execute(&pool).await.unwrap();
    let transport = provider_transport().unwrap();
    let client = transport.inner().unwrap();
    // Fail before send, while no external worker can pick up the reservation.
    let topic = Uuid::new_v4();
    let repository = Uuid::new_v4();
    sqlx::query("INSERT INTO topics(id,title) VALUES($1,'External Deep discussion')")
        .bind(topic)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO role_privileges(role_id,privilege_id) SELECT $1,id FROM privileges WHERE code='TOPIC_EDIT' ON CONFLICT DO NOTHING")
        .bind(role).execute(&pool).await.unwrap();
    let (_, missing) = accepted(client, &messages, &bearer, "@deep Missing input").await;
    let missing_run = submission(&pool, &missing).await.lease_token.unwrap();
    break_input_reference(&pool, missing_run).await;
    let workers = (0..2)
        .map(|_| {
            tokio::spawn(execution::serve_external_deep(
                pool.clone(),
                Some(encryption.clone()),
                shutdown.clone(),
            ))
        })
        .collect::<Vec<_>>();
    tokio::time::timeout(Duration::from_secs(8), async {
        while submission(&pool, &missing).await.state == "running" {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    storage_failure(&pool, missing_run, false).await;
    assert!(prompts.lock().unwrap().is_empty());
    // Two replacements arrive before the first POST returns. The new
    // submission waits for the running predecessor, the older queued one is
    // cancelled, and neither contributes to the completed history.
    let (_, first) = accepted(client, &messages, &bearer, "@deep Replace me").await;
    tokio::time::timeout(Duration::from_secs(8), async {
        while prompts.lock().unwrap().is_empty() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    let (_, queued) = accepted(client, &messages, &bearer, "Replace this as well").await;
    assert_eq!(submission(&pool, &queued).await.state, "queued");
    let mut answer = None;
    for (index, (text, outcome)) in [
        ("@deep First question", "completed"),
        ("Continue", "completed"),
        ("Stop", "cancelled"),
        ("Continue after stop", "completed"),
        ("Check quote", "interrupted"),
        ("Broken stream", "failed"),
        ("Unclosed stream", "failed"),
        ("Lost input after send", "failed"),
        ("New assignment", "completed"),
        ("Revoked", "interrupted"),
    ]
    .into_iter()
    .enumerate()
    {
        if text == "New assignment" {
            sqlx::query("UPDATE public.harnesses SET settings='{\"streams_ai_messages\":false}' WHERE id=$1")
                .bind(id)
                .execute(&pool)
                .await
                .unwrap();
            crate::app::chat::mcp_port::system::ensure_system_token(&pool, agent, &encryption)
                .await
                .unwrap();
            sqlx::query("UPDATE public.agent_harnesses SET provider_metadata='{\"galaris_extensions\":true,\"model_gateway\":\"galaris\",\"run_scoped_llm\":true}',revision=revision+1 WHERE agent_id=$1")
                .bind(agent)
                .execute(&pool)
                .await
                .unwrap();
        }
        let (body, input) = if matches!(text, "Continue" | "Check quote") {
            let quote = if text == "Continue" {
                answer.unwrap()
            } else {
                // Cancelled turns never appear in the completed history.
                // Only the explicit quote can bring this input into context.
                Uuid::parse_str(&queued).unwrap()
            };
            let mut body =
                json!({"client_message_id":Uuid::new_v4(),"text":text,"reply_to_message_id":quote});
            if text == "Continue" {
                body["displayed_repository_id"] = json!(repository);
                body["topic_id"] = json!(topic);
                body["context_text"] = json!("Synthetic selection");
            }
            let (status, response) = send(client, &messages, Some(&bearer), &body).await;
            assert_eq!(status, StatusCode::CREATED, "{response:?}");
            (body, response["id"].as_str().unwrap().to_owned())
        } else {
            accepted(client, &messages, &bearer, text).await
        };
        let row = submission(&pool, &input).await;
        if index == 0 {
            assert_eq!(row.state, "queued");
            assert_eq!(submission(&pool, &queued).await.state, "cancelled");
            assert!(submission(&pool, &first).await.stop_requested);
            assert_eq!(prompts.lock().unwrap().len(), 1);
            release.notify_one();
        }
        tokio::time::timeout(Duration::from_secs(8), async {
            while prompts.lock().unwrap().len() <= index + 1 {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .unwrap();
        let replay = send(client, &messages, Some(&bearer), &body).await;
        assert_eq!(replay.1["id"], input);
        let run: Uuid = sqlx::query_scalar(
            "SELECT i.id FROM public.deep_submissions d JOIN public.llm_inferences i
             ON i.id::text=d.inference_admission->>'claim'
             WHERE d.id=$1 AND i.request ? 'run_file' AND NOT i.request ? 'prompt'
               AND i.request->'llm_id'='null'::jsonb AND i.status='running'",
        )
        .bind(row.id)
        .fetch_one(&pool)
        .await
        .unwrap();
        let active = facade::get(&ctx, snapshot(run)).await.unwrap();
        assert_eq!(active["status"]["state"], "running");
        if outcome == "cancelled" {
            let stop = wire::Command::try_from(json!({
                "version":1,"type":"command","request_id":Uuid::new_v4(),"execution_id":run,
                "expected_revision":active["revision"],"action":"stop"
            }))
            .unwrap();
            let receipt = facade::command(&ctx, stop.clone()).await.unwrap();
            assert_eq!(facade::command(&ctx, stop).await.unwrap(), receipt);
            let stopped = client
                .post(format!("{deep}/{}/stop", row.id))
                .bearer_auth(&bearer)
                .send()
                .await
                .unwrap();
            assert_eq!(stopped.status(), StatusCode::NO_CONTENT);
        }
        if text == "Check quote" {
            sqlx::query(
                "UPDATE public.messenger_messages SET deleted_at=clock_timestamp() WHERE id=$1",
            )
            .bind(Uuid::parse_str(&queued).unwrap())
            .execute(&pool)
            .await
            .unwrap();
        }
        let grant = if !matches!(text, "New assignment" | "Revoked") {
            None
        } else {
            let (secret, context) = grants.try_recv().unwrap();
            assert_ne!(secret, context);
            let token = sqlx::query_scalar::<_, i32>(
                "SELECT token_id FROM public.runtime_run_grants WHERE run_key=$1 AND active",
            )
            .bind(row.id)
            .fetch_one(&pool)
            .await
            .unwrap();
            let mut tx = pool.begin().await.unwrap();
            assert!(
                crate::app::services::runtime_grants::resolve(
                    &mut tx,
                    &encryption,
                    &secret,
                    agent,
                    token
                )
                .await
                .unwrap()
                .is_some()
            );
            tx.rollback().await.unwrap();
            let key: String =
                sqlx::query_scalar("SELECT token_encrypted FROM agent_mcp_tokens WHERE id=$1")
                    .bind(token)
                    .fetch_one(&pool)
                    .await
                    .unwrap();
            let principal = encryption.decrypt(&key).unwrap();
            let post = |credential: &str| {
                client.post(format!("{}/api/llm/openai/chat/completions",messages.split("/api/").next().unwrap()))
                .bearer_auth(&principal).header("x-galaris-deep-context",credential)
                .json(&json!({"model":"synthetic-deep","messages":[{"role":"user","content":"Synthetic prompt"}]}))
            };
            assert_eq!(
                post(&secret).send().await.unwrap().status(),
                StatusCode::FORBIDDEN
            );
            assert_eq!(
                post(&context)
                    .header("x-galaris-run-context", &secret)
                    .send()
                    .await
                    .unwrap()
                    .status(),
                StatusCode::FORBIDDEN
            );
            assert_eq!(
                post(&context)
                    .header("x-galaris-deep-session-id", Uuid::new_v4().to_string())
                    .send()
                    .await
                    .unwrap()
                    .status(),
                StatusCode::FORBIDDEN
            );
            if text == "New assignment" {
                let discovered = client
                    .get(format!(
                        "{}/api/llm/openai/models",
                        messages.split("/api/").next().unwrap()
                    ))
                    .bearer_auth(&principal)
                    .header("x-galaris-deep-context", &context)
                    .send()
                    .await
                    .unwrap();
                assert_eq!(discovered.status(), StatusCode::OK);
                assert!(discovered.text().await.unwrap().contains("synthetic-deep"));
                let mut heartbeat = pool.begin().await.unwrap();
                sqlx::query("SELECT id FROM public.deep_submissions WHERE id=$1 FOR NO KEY UPDATE")
                    .bind(row.id)
                    .fetch_one(&mut *heartbeat)
                    .await
                    .unwrap();
                let (response, ()) = tokio::join!(post(&context).send(), async {
                    tokio::time::sleep(Duration::from_millis(60)).await;
                    heartbeat.commit().await.unwrap();
                });
                let response = response.unwrap();
                let status = response.status();
                let body = response.text().await.unwrap();
                assert_eq!(status, StatusCode::OK, "{body}");
                assert!(body.contains("Synthetic answer"));
                let calls:i64=sqlx::query_scalar("SELECT count(*) FROM llm_calls c JOIN deep_sessions s ON c.deep_session_id=s.id
                   WHERE c.agent_run_id=$1 AND c.agent_id=$2 AND c.deep_submission_id=$1 AND c.deep_session_id=$3
                     AND c.requester_user_id=s.requester_user_id AND c.purpose='conversation.deep' AND c.work_id IS NULL
                     AND c.total_tokens=5 AND c.status='completed'")
                    .bind(row.id).bind(agent).bind(row.session_id).fetch_one(&pool).await.unwrap();
                assert_eq!(calls, 1);
            }
            Some((secret, token, post(&context)))
        };
        if text == "Revoked"
            && let Some((secret, token, request)) = &grant
        {
            // The grant is live when the request starts. The permission is
            // revoked in the transaction holding the submission lock.
            let mut revoke = pool.begin().await.unwrap();
            sqlx::query("SELECT id FROM public.deep_submissions WHERE id=$1 FOR NO KEY UPDATE")
                .bind(row.id)
                .fetch_one(&mut *revoke)
                .await
                .unwrap();
            sqlx::query(
                "DELETE FROM public.role_privileges WHERE role_id=$1 AND privilege_id IN
                (SELECT id FROM public.privileges WHERE code='CHAT_SEND')",
            )
            .bind(role)
            .execute(&mut *revoke)
            .await
            .unwrap();
            let (refused, ()) = tokio::join!(request.try_clone().unwrap().send(), async {
                tokio::time::sleep(Duration::from_millis(60)).await;
                revoke.commit().await.unwrap();
            });
            let refused = refused.unwrap();
            assert_eq!(refused.status(), StatusCode::FORBIDDEN);
            assert!(!refused.headers().contains_key("x-galaris-inference-id"));
            let mut tx = pool.begin().await.unwrap();
            assert!(
                crate::app::services::runtime_grants::resolve(
                    &mut tx,
                    &encryption,
                    secret,
                    agent,
                    *token
                )
                .await
                .unwrap()
                .is_none()
            );
            tx.rollback().await.unwrap();
        }
        if text == "Lost input after send" {
            // The upstream will supply a successful answer. Losing the file
            // before settlement must prevent any publication or retry.
            break_input_reference(&pool, run).await;
        }
        if outcome != "cancelled" {
            release.notify_one();
        }
        let terminal = tokio::time::timeout(Duration::from_secs(8), async {
            loop {
                let current = submission(&pool, &input).await;
                if current.state != "running" {
                    break current;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(terminal.state, outcome);
        if text == "Lost input after send" {
            storage_failure(&pool, run, true).await;
        }
        if matches!(text, "Broken stream" | "Unclosed stream") {
            let mut tx = pool.begin().await.unwrap();
            let (_, _, _, failed) = InferenceStore::new(pool.clone())
                .terminal_in(&mut tx, run)
                .await
                .unwrap()
                .unwrap();
            assert!(!failed.success);
            assert!(failed.result.is_empty() && failed.messages.is_empty());
            assert!(failed.metadata.contains_key("error_code"));
            tx.rollback().await.unwrap();
        }
        if matches!(outcome, "completed" | "cancelled") {
            let settled = facade::get(&ctx, snapshot(run)).await.unwrap();
            assert_eq!(settled["status"]["state"], outcome);
            if outcome == "completed" {
                assert_eq!(
                    settled["latest"]["result"]["parts"][0]["text"],
                    "Synthetic Deep answer"
                );
            } else {
                assert!(!settled.to_string().contains("Synthetic Deep answer"));
            }
        }
        if text == "Revoked" {
            sqlx::query(
                "UPDATE public.deep_submissions
                 SET inference_admission=inference_admission || jsonb_build_object('call_id',gen_random_uuid())
                 WHERE id=$1",
            )
            .bind(row.id)
            .execute(&pool)
            .await
            .unwrap();
            assert!(facade::get(&ctx, snapshot(run)).await.is_err());
        }
        if let Some((_, _, stale)) = grant {
            assert_eq!(stale.send().await.unwrap().status(), StatusCode::FORBIDDEN);
            assert!(
                !sqlx::query_scalar::<_, bool>(
                    "SELECT active FROM public.runtime_run_grants WHERE run_key=$1"
                )
                .bind(row.id)
                .fetch_one(&pool)
                .await
                .unwrap()
            );
        }
        if index == 0 {
            answer = terminal.response_message_id;
        }
        assert_eq!(
            terminal.response_message_id.is_some(),
            outcome == "completed"
        );
        let text_events: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM public.deep_events WHERE submission_id=$1 AND kind='text'",
        )
        .bind(row.id)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(text_events, i64::from(outcome == "completed"));
        assert!(terminal.lease_token.is_none());
    }
    shutdown.cancel();
    inference.await.unwrap();
    for worker in workers {
        worker.await.unwrap();
    }
    assert_eq!(submission(&pool, &first).await.state, "cancelled");
    let observed = prompts.lock().unwrap();
    let calls = &observed[1..];
    assert_eq!(calls.len(), 10);
    assert!(calls[0]["native"].is_null());
    for call in &calls[1..8] {
        assert_eq!(call["session"], calls[0]["session"]);
        assert_eq!(call["native"], "synthetic-session");
    }
    assert_ne!(calls[8]["session"], calls[0]["session"]);
    assert!(calls[8]["native"].is_null());
    for call in observed.iter() {
        let system = call["messages"][0]["content"].as_str().unwrap();
        assert!(
            system.contains("Synthetic personality") && system.contains("Synthetic description")
        );
        assert!(!system.contains("Private"));
    }
    assert!(calls[..8].iter().all(|body| body["stream"] == true));
    assert!(calls[8..].iter().all(|body| body["stream"] == false));
    assert_eq!(calls[0]["messages"].as_array().unwrap().len(), 2);
    assert_eq!(calls[0]["messages"][1]["content"], "First question");
    assert!(calls[1]["messages"][0]["content"].as_str().unwrap()
        .contains("continuity=ongoing text chat with prior messages"));
    for (index, role, suffix) in [
        (1, "user", " | human] First question"),
        (2, "assistant", " | AI] Synthetic Deep answer"),
    ] {
        let message = &calls[1]["messages"][index];
        assert_eq!(message["role"], role);
        let content = message["content"].as_str().unwrap();
        assert!(content.starts_with('[') && content.contains(" | unknown | ") && content.ends_with(suffix));
        assert!(!content.contains("id:") && !content.contains("agent:"));
    }
    for (message, role, quoted, question) in [
        (
            &calls[1]["messages"][3],
            "assistant",
            "Synthetic Deep answer",
            "Continue",
        ),
        (
            calls[4]["messages"].as_array().unwrap().last().unwrap(),
            "user",
            "Replace this as well",
            "Check quote",
        ),
    ] {
        assert_eq!(message["role"], "user");
        let (reference, prompt) = message["content"]
            .as_str()
            .unwrap()
            .split_once("\n\n")
            .unwrap();
        let data = reference
            .strip_prefix("Reply reference (quoted Chat message): ")
            .unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(data).unwrap(),
            json!({"role":role,"text":quoted})
        );
        if question == "Continue" {
            assert_eq!(
                prompt,
                format!(
                    "Continue\n\nSynthetic selection\n\n[Displayed repository: galaris://code/{repository}]"
                )
            );
        } else {
            assert_eq!(prompt, question);
        }
    }
    assert!(!calls[3].to_string().contains("Stop"));
    assert_eq!(calls[8]["messages"].as_array().unwrap().len(), 2);
    assert_eq!(calls[8]["messages"][1]["content"], "New assignment");
    provider.abort();
    server.abort();
}

async fn model(
    headers: axum::http::HeaderMap,
    Json(body): Json<Value>,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    assert_eq!(headers["authorization"], "Bearer synthetic-api-key");
    assert!(!headers.contains_key("x-galaris-deep-context"));
    assert!(!headers.contains_key("x-galaris-deep-control"));
    assert_eq!(body["model"], "synthetic-deep-model");
    let frames = [
        json!({"choices":[{"index":0,"delta":{"role":"assistant","content":"Synthetic answer"},"finish_reason":null}]}),
        json!({"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}),
        json!({"choices":[],"usage":{"prompt_tokens":3,"completion_tokens":2,"total_tokens":5}}),
    ];
    let mut reply = String::new();
    for mut item in frames {
        item["model"] = body["model"].clone();
        item["object"] = json!("chat.completion.chunk");
        item["id"] = json!("chatcmpl-deep");
        item["created"] = json!(1);
        reply.push_str(&format!("data: {item}\n\n"));
    }
    reply.push_str("data: [DONE]\n\n");
    ([("content-type", "text/event-stream")], reply).into_response()
}

async fn completion(
    State((prompts, release, control)): State<(
        Arc<Mutex<Vec<Value>>>,
        Arc<Notify>,
        tokio::sync::mpsc::UnboundedSender<(String, String)>,
    )>,
    headers: axum::http::HeaderMap,
    Json(mut body): Json<Value>,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    assert_eq!(body["model"], "synthetic-deep");
    let streaming = body["stream"] == true;
    let question = &body["messages"].as_array().unwrap().last().unwrap()["content"];
    let stalled = question == "Stop";
    let broken = question == "Broken stream";
    let unclosed = question == "Unclosed stream";
    if streaming {
        assert!(headers.get("x-galaris-deep-control").is_none());
    } else {
        assert_eq!(headers["x-galaris-model-code"], "synthetic-deep");
        assert!(!headers.contains_key("x-galaris-agent-run-id"));
        control
            .send((
                headers["x-galaris-deep-control"]
                    .to_str()
                    .unwrap()
                    .to_owned(),
                headers["x-galaris-deep-context"]
                    .to_str()
                    .unwrap()
                    .to_owned(),
            ))
            .unwrap();
    }
    body["session"] = json!(
        headers
            .get("x-galaris-deep-session")
            .unwrap()
            .to_str()
            .unwrap()
    );
    body["native"] = json!(
        headers
            .get("x-galaris-deep-native-session")
            .map(|v| v.to_str().unwrap())
    );
    prompts.lock().unwrap().push(body);
    if stalled {
        // The stop command must settle without the provider ever replying.
        std::future::pending::<()>().await;
    }
    release.notified().await;
    if streaming {
        let start = json!({"choices":[{"delta":{"content":"Synthetic "}}]});
        let end = json!({"choices":[{"delta":{"content":"Deep answer"},"finish_reason":"stop"}]});
        let native = if broken {
            "unconfirmed"
        } else {
            "synthetic-session"
        };
        let event = json!({"session":native});
        let mut frames = format!(
            "event: galaris.deep-session/v1\ndata: {event}\n\ndata: {start}\n\ndata: {end}\n\n"
        );
        if broken {
            frames.push_str("data: {\"error\":\"late failure\"}\n\n");
        }
        frames.push_str("data: [DONE]\n\n");
        if unclosed {
            let wire = Body::from_stream(async_stream::stream! {
                yield Ok::<_, Infallible>(frames);
                std::future::pending::<()>().await;
            });
            return ([("content-type", "text/event-stream")], wire).into_response();
        }
        return (
            [("content-type", "text/event-stream; charset=utf-8")],
            frames,
        )
            .into_response();
    }
    Json(json!({"choices":[{"message":{"role":"assistant","content":"Synthetic Deep answer"}}]}))
        .into_response()
}
