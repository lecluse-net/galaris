use std::net::SocketAddr;

use crate::app::inference::embedded_anthropic;

use super::*;
#[path = "claude/calendar.rs"]
mod calendar;
#[path = "claude/browser.rs"]
mod browser;
#[path = "claude/dispatch.rs"]
mod dispatch;
#[path = "claude/console.rs"]
mod console;
#[path = "claude/documents.rs"]
mod documents;
#[path = "claude/lab.rs"]
mod lab;
#[path = "claude/pause.rs"]
mod pause;
#[path = "claude/writes.rs"]
mod writes;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Journey {
    Browser,
    Text,
    Translated,
    Calendar,
    Dispatched,
    Console,
    Documents,
    Lab,
    Pause,
    Writes,
}

const MODEL: &str = "fixture-native-claude-work";
const TRANSLATED_MODEL: &str = "accounts/fireworks/models/synthetic-work";
const PROMPT: &str = "Summarize the synthetic report.";
const ANSWER: &str = "The synthetic report is complete.";
const SECRET: &str = "synthetic-claude-work-provider-key";

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and the pinned Claude Agent executable"]
async fn postgres_work_official_claude_translates_the_work_catalogue() {
    crate::core::tls::install_default();
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    crate::app::llm::fixture_catalog::with_catalog_slot(
        &pool,
        "fireworks",
        run_forced_claude_work("high", Journey::Translated),
    )
    .await;
}

async fn translated_message(
    State((calls, use_tools)): State<(Arc<AtomicUsize>, bool)>,
    Json(request): Json<Value>,
) -> impl IntoResponse {
    let turn = calls.fetch_add(1, Ordering::SeqCst);
    assert_eq!(request["model"], TRANSLATED_MODEL);
    // Exercise the former Chat Completions parser limit on the way to Responses.
    let tools = request["tools"].as_array().unwrap();
    assert!(tools.len() > 128, "only {} tools reached the provider", tools.len());
    assert!(tools.iter().any(|tool| tool["name"] == "work_get"));
    assert!(tools.iter().all(|tool| tool["name"] != "console_exec"));
    let mut response = json!({
        "id":format!("resp_synthetic_{turn}"),"object":"response","model":request["model"],
        "created_at":1,"status":"completed",
        "output":[{"type":"message","id":"msg_synthetic","role":"assistant","status":"completed",
            "content":[{"type":"output_text","text":ANSWER,"annotations":[]}]}],
        "usage":{"input_tokens":11,"output_tokens":4,"total_tokens":15},
    });
    let mut events = Vec::new();
    if use_tools && turn == 0 {
        assert!(tools.iter().any(|tool| tool["name"] == "team_list"));
        // The provider may propose concurrent reads unless the caller opts out.
        let count = if request["parallel_tool_calls"] == false { 1 } else { 2 };
        response["output"] = Value::Array((0..count).map(|i| json!({
            "type":"function_call","id":format!("fc_{i}"),"call_id":format!("call_{i}"),
            "name":"team_list","arguments":json!({"limit":i+1}).to_string(),"status":"completed"
        })).collect());
    } else {
        if use_tools {
            let result = request["input"].as_array().unwrap().iter()
                .find(|item| item["type"] == "function_call_output").unwrap();
            assert_eq!(result["call_id"], "call_0");
        }
        events.push(json!({"type":"response.output_text.delta","item_id":"msg_synthetic",
            "output_index":0,"content_index":0,"delta":ANSWER}));
    }
    for (index, item) in response["output"].as_array().unwrap().iter().enumerate() {
        events.push(json!({"type":"response.output_item.done","output_index":index,"item":item}));
    }
    events.push(json!({"type":"response.completed","response":response}));
    let data = events
        .into_iter()
        .map(|event| format!("data: {event}\n\n"))
        .collect::<String>();
    ([(CONTENT_TYPE, "text/event-stream")], data)
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and the pinned Claude Agent executable"]
async fn postgres_work_official_claude_runs_through_the_native_http_worker() {
    for effort in ["standard", "high"] {
        run_forced_claude_work(effort, Journey::Text).await;
    }
}

async fn run_forced_claude_work(effort: &str, journey: Journey) {
    let pool = PgPoolOptions::new()
        .max_connections(8)
        .connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test",
    );
    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".to_owned());
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let calls = Arc::new(AtomicUsize::new(0));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_url = format!("http://{}/v1", listener.local_addr().unwrap());
    let slot = Arc::new(std::sync::Mutex::new(String::new()));
    let directory = journey == Journey::Text && effort == "high";
    let translated = matches!(journey, Journey::Translated | Journey::Dispatched);
    let upstream = match journey {
        Journey::Browser => Router::new().route("/v1/messages", post(browser::serve)),
        Journey::Translated | Journey::Dispatched => Router::new()
            .route("/v1/responses", post(translated_message))
            .route("/api/alpha/decisions", post(dispatch::decide))
            .with_state((calls.clone(), journey == Journey::Translated)),
        Journey::Lab => Router::new().route("/v1/messages", post(lab::serve)).with_state((pool.clone(), calls.clone(), slot.clone())),
        Journey::Writes => Router::new().route("/v1/messages", post(writes::serve)).with_state(slot.clone()),
        Journey::Pause => Router::new().route("/v1/messages", post(pause::serve)).with_state((calls.clone(),slot.clone())),
        Journey::Calendar => Router::new().route("/v1/messages", post(calendar::serve)).with_state(slot.clone()),
        Journey::Console => Router::new().route("/v1/messages", post(console::serve)).with_state(slot.clone()),
        Journey::Documents => Router::new().route("/v1/messages", post(documents::serve)).with_state(slot.clone()),
        Journey::Text => Router::new().route("/v1/messages", post(anthropic_message)).with_state((calls.clone(), directory)),
    }
        .route(
            "/v1/messages/count_tokens",
            post(|| async { Json(json!({"input_tokens":11})) }),
        );
    let upstream = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });

    let fixture = Uuid::new_v4().simple().to_string();
    let (owner, email) = user(&pool, &format!("claude-work-{fixture}"), "en").await;
    let role = role(&pool, &format!("claude-work-{fixture}")).await;
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("INSERT INTO public.role_privileges (role_id,privilege_id)
        SELECT $1,id FROM public.privileges
        WHERE $3 OR code='WORK_EDIT' OR ($2 AND code='PERMISSION_DECIDE')")
        .bind(role)
        .bind(journey != Journey::Text)
        .bind(translated)
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("INSERT INTO public.assignments (user_id,role_id,is_default) VALUES($1,$2,true)")
        .bind(owner)
        .bind(role)
        .execute(&mut *tx)
        .await
        .unwrap();
    let provider: i32 = sqlx::query_scalar(
        "INSERT INTO public.llm_providers(name,catalog_code,base_url,api_key,max_concurrent_calls)
         VALUES($1,$4,$2,$3,1) RETURNING id",
    )
    .bind(format!("Synthetic Work Claude {fixture}"))
    .bind(&upstream_url)
    .bind(encryption.encrypt(SECRET))
    .bind(if translated { "fireworks" } else { "anthropic-api" })
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let llm: i32 = sqlx::query_scalar(
        "INSERT INTO public.llms(llm_provider_id,code,llm_name,label,cost_per_input_token,cost_per_output_token)
         VALUES($1,$2,$3,'Synthetic Work Claude',2,3) RETURNING id",
    )
    .bind(provider)
    .bind(format!("claude-work-model-{fixture}"))
    .bind(if translated { TRANSLATED_MODEL } else { MODEL })
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let profile: i32 = sqlx::query_scalar(
        "INSERT INTO public.llm_profiles
           (code,label,created_at,updated_at,text_standard_llm_id,text_high_llm_id,text_high_reasoning_effort)
         VALUES($1,'Synthetic Work Claude',now(),now(),
                CASE WHEN $3 THEN NULL ELSE $2 END,CASE WHEN $3 THEN $2 ELSE NULL END,$4)
         RETURNING id",
    )
    .bind(format!("claude-work-profile-{fixture}"))
    .bind(llm)
    .bind(effort == "high")
    .bind((journey == Journey::Translated).then_some("xhigh"))
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    if journey == Journey::Dispatched {
        dispatch::configure(&mut tx, profile, &upstream_url).await;
    }
    let title: i32 = sqlx::query_scalar(
        "INSERT INTO public.titles(label,gender) VALUES('Synthetic Work Claude','F') RETURNING id",
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let agent: i32 = sqlx::query_scalar(
        "INSERT INTO public.agents(code,user_id,title_id,first_name,last_name,agent_driver,profile_id)
         VALUES($1,$2,$3,'Synthetic','Claude',$5,$4) RETURNING id",
    )
    .bind(format!("claude-work-agent-{fixture}"))
    .bind(owner)
    .bind(title)
    .bind(profile)
    .bind(if effort == "standard" { "internal" } else { "claude_embedded" })
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    if translated {
        sqlx::query(
            "INSERT INTO public.connections (service_id,agent_id,active)
             SELECT id,$1,true FROM public.services WHERE NOT can_disable OR code IN
             ('agent','service','project','process','browser','skills','lab')",
        )
        .bind(agent)
        .execute(&mut *tx)
        .await
        .unwrap();
    }
    if !directory {
        crate::app::skill::disable_shared_for_test(&mut *tx, agent).await.unwrap();
    }
    if directory {
        let added = sqlx::query("INSERT INTO public.connections (service_id,agent_id,active)
            SELECT id,$1,true FROM public.services WHERE code='agent'")
            .bind(agent).execute(&mut *tx).await.unwrap();
        assert_eq!(added.rows_affected(), 1);
    }
    if journey == Journey::Pause {
        sqlx::query("INSERT INTO public.role_privileges (role_id,privilege_id)
            SELECT $1,id FROM public.privileges WHERE code IN ('MEMORY_ACCESS','MEMORY_EDIT','SKILL_ACCESS')")
            .bind(role).execute(&mut *tx).await.unwrap();
        sqlx::query("INSERT INTO public.connections (service_id,agent_id,active)
            SELECT id,$1,true FROM public.services WHERE code IN ('agent','memory','skills','work')")
            .bind(agent).execute(&mut *tx).await.unwrap();
        sqlx::query("INSERT INTO public.work(id,label,ai,cost,agent_id,requester_user_id,status)
            VALUES(gen_random_uuid(),'Synthetic context report',false,0,$1,$2,'ERROR')")
            .bind(agent).bind(owner).execute(&mut *tx).await.unwrap();
        sqlx::query("INSERT INTO public.connection_function_state(connection_id,function_name,enabled,state)
            SELECT c.id,'team_list',true,'ask' FROM public.connections c
            JOIN public.services s ON s.id=c.service_id WHERE c.agent_id=$1 AND s.code='agent'")
            .bind(agent).execute(&mut *tx).await.unwrap();
        let skill: i32 = sqlx::query_scalar("INSERT INTO public.skills(code,label,owner_agent_id)
            VALUES('pause-guide','Guide',$1) RETURNING id")
            .bind(agent).fetch_one(&mut *tx).await.unwrap();
        sqlx::query("INSERT INTO public.agent_skills(agent_id,skill_id,active) VALUES($1,$2,true)")
            .bind(agent).bind(skill).execute(&mut *tx).await.unwrap();
        *slot.lock().unwrap() = skill.to_string();
        let package = std::path::PathBuf::from(std::env::var_os("GALARIS_SKILLS_ROOT").unwrap())
            .join(format!(".personal/{agent}/pause-guide"));
        std::fs::create_dir_all(&package).unwrap();
        std::fs::write(package.join("SKILL.md"),
            format!("---\nname: pause-guide\ndescription: Synthetic instructions\n---\n{}Private amber marker\n",
                "Synthetic guidance.\n".repeat(10_000))).unwrap();
    }
    tx.commit().await.unwrap();

    let shutdown = CancellationToken::new();
    let signing_key = params::auth_key(&pool, &encryption).await.unwrap();
    let bearer = token(owner, &email, role, &signing_key);
    let state = AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: Some(encryption.clone()),
        shutdown: shutdown.clone(),
    };
    let operator =
        crate::core::user::Actor::authenticate(&state, &axum::http::HeaderMap::new(), &bearer)
            .await
            .unwrap();
    let reject = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let gateway = match journey {
        Journey::Documents => documents::gateway(slot.clone()),
        Journey::Dispatched => dispatch::gateway(reject.clone()),
        _ => embedded_anthropic::routes(),
    };
    let server = routes()
        .merge(gateway)
        .merge(crate::app::services::authorization_read_router::routes())
        .with_state(state);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:8000")
        .await
        .unwrap();
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            server.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    });
    let transport = provider_transport().unwrap();
    let client = transport.inner().unwrap();
    let base = "http://127.0.0.1:8000/api/work";
    if !matches!(journey, Journey::Text | Journey::Translated) {
        let stop = shutdown.child_token();
        let mut worker = tokio::spawn(native_text::serve(pool.clone(), Some(encryption.clone()), stop.clone()));
        match journey {
            Journey::Browser => Box::pin(browser::journey(&pool, client, base, agent, &bearer)).await,
            Journey::Lab => Box::pin(lab::journey(&pool,client,base,agent,&bearer,slot,&calls)).await,
            Journey::Pause => {
                let work = launch(client,base,agent,&bearer,PROMPT).await;
                let url = format!("{base}/{work}");
                for turn in [1, 3, 5, 7] {
                    if turn == 7 {
                        pause::remember_team_list(&pool, client, base, &bearer, work).await;
                    }
                    Box::pin(pause::park(&pool,client,&url,&bearer,work,&calls,turn)).await;
                    if turn == 5 {
                        stop.cancel();
                        worker.await.unwrap();
                        worker = tokio::spawn(native_text::serve(pool.clone(), Some(encryption.clone()), shutdown.clone()));
                    }
                    response(client.post(format!("{url}/resume")).bearer_auth(&bearer),StatusCode::OK).await;
                }
                Box::pin(pause::finish(&pool,work,&calls)).await;
            }
            Journey::Writes => Box::pin(writes::journey(&pool,client,base,agent,&bearer,slot,owner,role,&encryption)).await,
            Journey::Calendar => Box::pin(calendar::journey(&pool,client,base,agent,&bearer,slot)).await,
            Journey::Dispatched => {
                Box::pin(dispatch::journey(&pool, client, base, agent, &bearer, &encryption, &reject)).await;
                assert_eq!(calls.load(Ordering::SeqCst), 4);
            }
            Journey::Console => Box::pin(console::journey(&pool,client,base,agent,&bearer,&encryption,slot)).await,
            Journey::Documents => Box::pin(documents::journey(&pool,client,base,agent,&bearer,slot,&encryption)).await,
            Journey::Text | Journey::Translated => unreachable!(),
        }
        shutdown.cancel();
        worker.await.unwrap();
        server.abort();
        upstream.abort();
        sqlx::query("UPDATE public.llm_providers SET catalog_code=NULL WHERE id=$1")
            .bind(provider).execute(&pool).await.unwrap();
        return;
    }
    let draft = client
        .post(base)
        .bearer_auth(&bearer)
        .header(CONTENT_TYPE, "application/json")
        .header("X-Editorial-Profile-Version", "1")
        .body(
            json!({"label":"Synthetic Claude work", "objective":format!("<p>{PROMPT}</p>"),
            "agent_id":agent,"forced_route":"EXEC","forced_effort":effort})
            .to_string(),
        )
        .send()
        .await
        .unwrap();
    let status = draft.status();
    let draft = draft.text().await.unwrap();
    assert_eq!(status, StatusCode::CREATED, "{draft}");
    let draft: Value = serde_json::from_str(&draft).unwrap();
    let work: Uuid = serde_json::from_value(draft["id"].clone()).unwrap();
    for _ in 0..2 {
        let run = client
            .post(format!("{base}/{work}/run"))
            .bearer_auth(&bearer)
            .send()
            .await
            .unwrap();
        assert_eq!(
            run.status(),
            StatusCode::OK,
            "{}",
            run.text().await.unwrap()
        );
    }
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    let work_worker = tokio::spawn(native_text::serve(
        pool.clone(),
        Some(encryption),
        shutdown.clone(),
    ));
    let outcome = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let response = client
                .get(format!("{base}/{work}/full"))
                .bearer_auth(&bearer)
                .send()
                .await
                .unwrap();
            let status = response.status();
            let body = response.text().await.unwrap();
            assert_eq!(status, StatusCode::OK, "{body}");
            let work: Value = serde_json::from_str(&body).unwrap();
            if matches!(work["status"].as_str(), Some("SUCCESS" | "ERROR")) {
                break work;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await;
    shutdown.cancel();
    work_worker.await.unwrap();
    server.abort();
    upstream.abort();
    let _ = server.await;
    let _ = upstream.await;
    sqlx::query("UPDATE public.llm_providers SET catalog_code=NULL WHERE id=$1")
        .bind(provider)
        .execute(&pool)
        .await
        .unwrap();

    let outcome = outcome.expect("the worker should settle the Work");
    assert_eq!(outcome["status"], "SUCCESS", "{outcome}");
    assert_eq!(outcome["effort"], effort);
    assert_eq!(outcome["execution_result"]["result"], ANSWER);
    assert_eq!(
        outcome["execution_result"]["metadata"]["model_fallback_used"],
        false
    );
    let uses_team_list = directory || journey == Journey::Translated;
    if uses_team_list {
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        let statuses: Vec<Value> = sqlx::query_scalar(
            "SELECT tool_calls FROM public.llm_calls WHERE work_id=$1 AND status='completed' ORDER BY started_at"
        ).bind(work).fetch_all(&pool).await.unwrap();
        assert_eq!(statuses.len(), 2);
        assert_eq!(statuses[0][0]["name"], "team_list");
        assert_eq!(statuses[0][0]["status"], "completed");
        assert_eq!(statuses[1], json!([]));
    }
    let requests = if uses_team_list { 2 } else { 1 };
    assert!((outcome["cost"].as_f64().unwrap() - 0.000034 * requests as f64).abs() < 1e-10);
    assert_eq!(calls.load(Ordering::SeqCst), requests);
    let results: Vec<(Uuid, Uuid, Value, Value)> = sqlx::query_as(
        "SELECT i.id,a.id,i.request,a.result FROM public.llm_inferences i
         JOIN public.llm_inference_attempts a ON a.inference_id=i.id
         WHERE i.authority->>'source_kind'='work' AND i.authority->>'source_id'=$1
           AND a.status='completed' AND a.final_sequence IS NOT NULL",
    )
    .bind(work.to_string())
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(results.len(), 1);
    let (run, attempt, input, receipt) = results.into_iter().next().unwrap();
    assert_eq!(input["execution"]["level"], "agent_run");
    assert!(input["run_file"].is_string() && input.get("prompt").is_none());
    assert!(receipt["run_file"].is_string() && receipt.get("messages").is_none());
    let result = crate::app::inference::store::hydrate_result(run, attempt, receipt)
        .await
        .unwrap();
    assert_eq!(result["result"], ANSWER);
    assert_eq!(result["usage"]["requests"], requests);
    let receipts: Vec<(bool, i32, i32)> = sqlx::query_as(
        "SELECT COALESCE(c.work_attempt_id=a.id AND c.agent_run_id::text=a.data#>>'{agent_run,request_run_id}'
                 AND c.agent_id=$2 AND c.llm_id=$3 AND c.status='completed'
                 AND c.purpose='agent.exec' AND c.inference_attempt_id IS NULL
                 AND a.phase='DISPATCH' AND a.attempt_number=2
                 AND a.data#>>'{agent_run,executor_profile_effort}'=$4,false),
                c.input_tokens,c.output_tokens
         FROM public.llm_calls c JOIN public.work_attempts a ON a.id=c.work_attempt_id
           AND a.work_id=c.work_id WHERE c.work_id=$1",
    )
    .bind(work)
    .bind(agent)
    .bind(llm)
    .bind(effort)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(receipts, vec![(true, 11, 4); requests]);
    assert!(!sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS (SELECT FROM public.llm_call_events e JOIN public.llm_calls c ON c.id=e.call_id
         WHERE c.work_id=$1 AND e.payload->>'kind'='message' AND e.payload#>>'{message,content}'=$2)",
    )
    .bind(work)
    .bind(ANSWER)
    .fetch_one(&pool)
    .await
    .unwrap());
    let call: Uuid = sqlx::query_scalar("SELECT id FROM public.llm_calls WHERE work_id=$1 ORDER BY started_at DESC LIMIT 1")
        .bind(work)
        .fetch_one(&pool)
        .await
        .unwrap();
    let mut db = pool.acquire().await.unwrap();
    let trace = crate::app::inference::store::hydrate_trace(&mut db, call)
        .await
        .unwrap()
        .expect("authorized Claude trace");
    assert_eq!(trace["response_text"], ANSWER);
    drop(db);
    let ctx = crate::app::orchestration::execution::Context {
        pool: &pool,
        actor: &operator,
        key: None,
    };
    use crate::app::inference::store::approvals::tests::snapshot;
    let before = Box::pin(snapshot(&ctx, run)).await;
    assert_eq!(before["usage"]["model_calls"], requests);
    assert_eq!(before["latest"]["result"]["parts"][0]["text"], ANSWER);
    if !uses_team_list { assert_eq!(before["blocks"], json!([])); }
    sqlx::query(
        "UPDATE llm_calls SET cost=0.25, inference_cost=0.25, cost_estimated=false WHERE id=$1",
    )
    .bind(call)
    .execute(&pool)
    .await
    .unwrap();
    let after = Box::pin(snapshot(&ctx, run)).await;
    assert_eq!(after["usage"]["cost_usd"], if uses_team_list { "0.250034" } else { "0.25" });
    assert_eq!(before["latest"], after["latest"]);
    assert_eq!(calls.load(Ordering::SeqCst), requests);
}

fn tool_response(request:&Value, step:u64, name:&str, args:Value) -> impl IntoResponse + use<> {
    let done = name.is_empty();
    let wire_name = format!("mcp__galaris__{name}");
    let declarations = request["tools"].as_array().unwrap();
    assert_eq!(request["tool_choice"]["disable_parallel_tool_use"], true);
    let (block, delta, reason) = if done {
        (
            json!({"type":"text","text":""}),
            json!({"type":"text_delta","text":ANSWER}),
            "end_turn",
        )
    } else {
        assert!(
            declarations.iter().any(|tool| tool["name"] == wire_name
                && tool["input_schema"]["additionalProperties"] == false),
            "missing {name}"
        );
        (
            json!({"type":"tool_use","id":format!("toolu_cmd_{step}"),"name":wire_name,"input":{}}),
            json!({"type":"input_json_delta","partial_json":args.to_string()}),
            "tool_use",
        )
    };
    message(MODEL, step, block, delta, reason, (11, 4))
}

pub(super) use embedded_anthropic::fixture::message;

async fn launch(client: &reqwest::Client, base: &str, agent: i32, token: &str, objective:&str) -> Uuid {
    let draft = response(client.post(base).bearer_auth(token).header(CONTENT_TYPE,"application/json").header("X-Editorial-Profile-Version","1")
        .body(json!({"label":"Synthetic Work","objective":format!("<p>{objective}</p>"),"agent_id":agent,"forced_route":"EXEC","forced_effort":"standard"}).to_string()), StatusCode::CREATED).await;
    let work: Uuid = serde_json::from_value(draft["id"].clone()).unwrap();
    response(
        client.post(format!("{base}/{work}/run")).bearer_auth(token),
        StatusCode::OK,
    )
    .await;
    work
}

async fn anthropic_message(
    State((calls, directory)): State<(Arc<AtomicUsize>, bool)>,
    headers: HeaderMap,
    Json(request): Json<Value>,
) -> impl IntoResponse {
    assert_eq!(headers.get("x-api-key").unwrap(), SECRET);
    assert_eq!(request["model"], MODEL);
    assert_eq!(request["stream"], true);
    assert!(request["messages"].to_string().contains(PROMPT));
    let turn = calls.fetch_add(1, Ordering::SeqCst);
    let name = "mcp__galaris__team_list";
    if directory {
        let tools = request["tools"].as_array().unwrap();
        assert!(tools.iter().any(|tool| tool["name"] == name && tool["input_schema"]["properties"]["limit"].is_object()));
        assert!(tools.iter().all(|tool| tool["name"].as_str().unwrap().starts_with("mcp__galaris__") && tool["name"] != "mcp__galaris__console_exec"));
        if turn == 1 {
            let result = &request["messages"].as_array().unwrap().last().unwrap()["content"][0];
            assert_eq!(result["tool_use_id"], "toolu_teams");
            let page = result["content"].as_str().or_else(|| result["content"][0]["text"].as_str()).unwrap();
            assert_eq!(serde_json::from_str::<Value>(page).unwrap()["limit"], 1);
        }
    } else {
        assert!(request["tools"].as_array().is_none_or(Vec::is_empty));
    }
    let (block, delta, reason) = if directory && turn == 0 {
        (json!({"type":"tool_use","id":"toolu_teams","name":name,"input":{}}),
         json!({"type":"input_json_delta","partial_json":json!({"limit":1}).to_string()}), "tool_use")
    } else {
        (json!({"type":"text","text":""}), json!({"type":"text_delta","text":ANSWER}), "end_turn")
    };
    message(MODEL, turn as u64, block, delta, reason, (11, 4))
}
