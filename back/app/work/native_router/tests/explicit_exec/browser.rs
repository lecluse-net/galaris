use super::*;
use axum::{response::Html, routing::get};
use tokio::time::Instant;

#[tokio::test]
#[ignore = "requires isolated PostgreSQL, browser-executor and a disposable shared browser credential"]
async fn postgres_work_http_browser_session_is_private_and_released() {
    explicit_journey(Journey::Browser).await;
}

pub(super) async fn serve(
    State((pool, slot)): State<(PgPool, Arc<Mutex<String>>)>,
    Json(request): Json<Value>,
) -> impl IntoResponse {
    let model = &request["model"];
    let mut state: Value = serde_json::from_str(&slot.lock().unwrap()).unwrap();
    let step = state["step"].as_u64().unwrap();
    let last = request["messages"].as_array().unwrap().last().unwrap();
    let mut result = json!({});
    if step > 0 {
        assert_eq!(last["role"], "tool");
        result = serde_json::from_str(last["content"].as_str().unwrap()).unwrap();
        if step == 1 || step == 14 {
            state["session"] = result["session_id"].clone();
        }
        assert_eq!(result["session_id"], state["session"]);
    }
    if step == 14 {
        let work: Uuid = serde_json::from_value(state["work"].clone()).unwrap();
        let run:String=sqlx::query_scalar("SELECT data#>>'{native_text,claim,run_id}' FROM work_attempts WHERE work_id=$1 AND data#>>'{native_text,claim,run_id}' IS NOT NULL ORDER BY attempt_number DESC LIMIT 1")
            .bind(work).fetch_one(&pool).await.unwrap();
        let agent = state["agent"].as_i64().unwrap();
        let connection = state["connection"].as_i64().unwrap();
        let mut read = json!({"owner":{"agent_id":agent,"work_id":format!("{work}:{run}:{connection}")},"action":"content","session_id":state["session"]});
        assert!(
            crate::app::browser::render_browser("action", read.clone(), 65536)
                .await
                .is_ok()
        );
        let mut inspect = read.clone();
        inspect["action"] = json!("inspect");
        let snapshot: Value = serde_json::from_slice(
            &crate::app::browser::render_browser("action", inspect, 65536)
                .await
                .unwrap(),
        )
        .unwrap();
        let mut scroll = read.clone();
        scroll["action"] = json!("scroll");
        scroll["delta_y"] = json!(50);
        scroll["expected_snapshot"] = snapshot;
        crate::app::browser::render_browser("action", scroll.clone(), 65536)
            .await
            .unwrap();
        assert!(
            crate::app::browser::render_browser("action", scroll, 65536)
                .await
                .is_err()
        );
        state["read"] = read.clone();
        read["owner"]["agent_id"] = json!(agent + 1);
        assert!(
            crate::app::browser::render_browser("action", read, 65536)
                .await
                .is_err()
        );
    }
    let id = &state["session"];
    let page = "http://garden.test:8000/";
    let (name, args) = match step {
        0 | 13 => {
            if step == 13 {
                assert!(result.get("content").is_none());
                assert_eq!(result["error"], "session_not_found");
            }
            ("browser_open", json!({"url":page,"output":"content"}))
        }
        1 | 3 => {
            let line = result["content"]
                .as_str()
                .unwrap()
                .lines()
                .find(|line| line.contains(if step == 1 { "textbox" } else { "button" }))
                .unwrap_or_else(|| panic!("Missing synthetic control at step {step}: {result}"));
            let reference = line
                .split("ref=")
                .nth(1)
                .unwrap()
                .split(']')
                .next()
                .unwrap();
            if step == 1 {
                (
                    "browser_type",
                    json!({"session_id":id,"ref":reference,"text":"Amber"}),
                )
            } else {
                ("browser_click", json!({"session_id":id,"ref":reference}))
            }
        }
        2 => ("browser_press", json!({"session_id":id,"key":"Tab"})),
        4 => {
            assert!(result["content"].as_str().unwrap().contains("Picked Amber"));
            (
                "browser_navigate",
                json!({"session_id":id,"url":format!("{page}second")}),
            )
        }
        5 => {
            assert_eq!(result["title"], "Second");
            ("browser_back", json!({"session_id":id}))
        }
        6 => {
            assert_eq!(result["title"], "Garden");
            ("browser_scroll", json!({"session_id":id,"delta_y":25}))
        }
        7 => (
            "browser_content",
            json!({"session_id":id,"offset":0,"max_chars":1000}),
        ),
        8 => {
            assert!(result["content"].as_str().unwrap().contains("Garden"));
            (
                "browser_screenshot",
                json!({"session_id":id,"image_format":"png"}),
            )
        }
        9 => {
            let parts = result["parts"].as_array().unwrap();
            assert!(parts.len() >= 2);
            assert!(
                parts.iter().all(|p| p.get("data").is_none()
                    && p["path"].as_str().unwrap().starts_with("file://"))
            );
            assert_ne!(parts[0]["path"], parts[1]["path"]);
            let part = &parts[0];
            assert_eq!(part["mime_type"], "image/png");
            state["file"] = part["path"].clone();
            ("browser_close", json!({"session_id":result["session_id"]}))
        }
        10 => {
            assert_eq!(result["closed"], true);
            ("browser_close", json!({"session_id":id}))
        }
        11 => {
            assert_eq!(result["closed"], false);
            assert_eq!(result["error"], "session_not_found");
            ("browser_content", json!({"session_id":id}))
        }
        12 => {
            assert_eq!(result["error"], "session_not_found");
            ("browser_navigate", json!({"session_id":id,"url":page}))
        }
        14 => ("", json!({})),
        _ => panic!("Browser operation repeated"),
    };
    state["step"] = json!(step + 1);
    *slot.lock().unwrap() = state.to_string();
    let done = name.is_empty();
    let delta = if done {
        json!({"role":"assistant","content":ANSWER_BODY})
    } else {
        assert!(
            request["tools"]
                .as_array()
                .unwrap()
                .iter()
                .any(|t| t["function"]["name"] == name),
            "{name}"
        );
        json!({"role":"assistant","tool_calls":[{"index":0,"id":format!("page-{step}"),"type":"function","function":{"name":name,"arguments":args.to_string()}}]})
    };
    let chunk = json!({"id":format!("browser-{step}"),"object":"chat.completion.chunk","created":1,"model":model,
        "choices":[{"index":0,"delta":delta,"finish_reason":null}]});
    let end = json!({"id":format!("browser-{step}"),"object":"chat.completion.chunk","created":1,"model":model,
        "choices":[{"index":0,"delta":{},"finish_reason":if done{"stop"}else{"tool_calls"}}],
        "usage":{"prompt_tokens":7,"completion_tokens":3,"total_tokens":10}});
    (
        [(CONTENT_TYPE, "text/event-stream")],
        format!("data: {chunk}\n\ndata: {end}\n\ndata: [DONE]\n\n"),
    )
        .into_response()
}

pub(super) async fn journey(
    pool: &PgPool,
    client: &reqwest::Client,
    base: &str,
    agent: i32,
    owner: i32,
    token: &str,
    slot: Arc<Mutex<String>>,
) {
    use crate::app::browser;
    sqlx::query("INSERT INTO params(name,value) VALUES ('BROWSER_SESSION_TTL_SECONDS','10')
        ON CONFLICT(name) DO UPDATE SET value=excluded.value")
        .execute(pool).await.unwrap();
    let root = crate::core::storage::configured_file_root()
        .filter(|root| root.starts_with(std::env::temp_dir()))
        .unwrap();
    let store:Uuid=sqlx::query_scalar("INSERT INTO file_stores(id,code) VALUES(gen_random_uuid(),'disk') ON CONFLICT(code) DO UPDATE SET code=excluded.code RETURNING id").fetch_one(pool).await.unwrap();
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join(".store-uuid"), store.to_string()).unwrap();
    sqlx::query("INSERT INTO services(code,label,description,connection_schema) VALUES('browser','Browser','','{}') ON CONFLICT(code) DO NOTHING").execute(pool).await.unwrap();
    sqlx::query("UPDATE services SET connection_schema=$1,global_params=$2 WHERE code='browser'")
        .bind(json!({"params":{"allow_local_network":{"type":"boolean"}}}))
        .bind(json!({"allow_local_network":{"value":"true","forced":true}}))
        .execute(pool)
        .await
        .unwrap();
    let connection:i32=sqlx::query_scalar("INSERT INTO connections(agent_id,service_id,active) SELECT $1,id,true FROM services WHERE code='browser' RETURNING id").bind(agent).fetch_one(pool).await.unwrap();
    sqlx::query("INSERT INTO permission_decisions(id,agent_id,permission_key,approver_user_id,question,allowed,answered_at)
        VALUES(gen_random_uuid(),$1,'browser:v1:local:http://garden.test:8000',$2,'Synthetic garden',true,clock_timestamp())")
        .bind(agent).bind(owner).execute(pool).await.unwrap();
    let mut tx = pool.begin().await.unwrap();
    use crate::app::services::native_capabilities::browser as caps;
    assert!(
        caps::account(&mut tx, agent, &caps::TOOLS[0])
            .await
            .is_err()
    );
    tx.commit().await.unwrap();
    let listener = tokio::net::TcpListener::bind("0.0.0.0:8000").await.unwrap();
    let app=browser::routes().with_state(AppState{pool:pool.clone(),encryption:None,secure_cookies:false,shutdown:Default::default()})
        .route("/",get(||async{Html(r#"<title>Garden</title><h1>Garden</h1><input id="plant"><button onclick="document.querySelector('h1').textContent='Picked '+document.querySelector('input').value">Choose</button><div style="height:4200px"></div>"#)}))
        .route("/second",get(||async{Html("<title>Second</title><h1>Second</h1>")}));
    let web = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let draft=response(client.post(base).bearer_auth(token).header(CONTENT_TYPE,"application/json").header("X-Editorial-Profile-Version","1")
        .body(json!({"label":"Garden","objective":"<p>Inspect the garden.</p>","agent_id":agent,"forced_route":"EXEC"}).to_string()), StatusCode::CREATED).await;
    let work: Uuid = serde_json::from_value(draft["id"].clone()).unwrap();
    *slot.lock().unwrap() =
        json!({"step":0,"work":work,"agent":agent,"connection":connection}).to_string();
    native_text::historical::forced(pool, work).await;
    response(
        client.post(format!("{base}/{work}/run")).bearer_auth(token),
        StatusCode::OK,
    )
    .await;
    let approvals = base.replace("/work", "/services/action-authorizations");
    let current_step = || {
        serde_json::from_str::<Value>(&slot.lock().unwrap()).unwrap()["step"]
            .as_u64()
            .unwrap()
    };
    let read = || {
        response(
            client.get(format!("{base}/{work}/full")).bearer_auth(token),
            StatusCode::OK,
        )
    };
    let terminal = |full: &Value| {
        matches!(
            full["status"].as_str(),
            Some("SUCCESS" | "ERROR" | "CANCELLED")
        )
    };
    for step in [1, 2, 3, 4, 5, 14] {
        // The last two approvals span eight calls, including a full-page
        // screenshot. Bound inactivity per operation, as the browser does.
        let mut observed = current_step();
        let budget = Duration::from_secs(40);
        let mut deadline = Instant::now() + budget;
        let mut check_status = Instant::now() + Duration::from_secs(1);
        let id = loop {
            let pending = async {
                if Instant::now() >= check_status {
                    let full = read().await;
                    assert!(
                        !terminal(&full),
                        "Work ended before browser approval {step} at step {observed}, status {}, feedback {}",
                        full["status"],
                        full["feedback"]
                    );
                    check_status = Instant::now() + Duration::from_secs(1);
                }
                response(
                    client
                        .get(format!("{approvals}?agent_id={agent}&status=pending"))
                        .bearer_auth(token),
                    StatusCode::OK,
                )
                .await
            };
            let list = tokio::time::timeout_at(deadline, pending)
                .await
                .unwrap_or_else(|_| {
                    panic!("No progress waiting for browser approval {step} at step {observed}")
                });
            if let Some(id) = list["items"][0]["id"].as_str() {
                break id.to_owned();
            }
            let current = current_step();
            assert!(current <= step, "Skipped browser approval at step {step}");
            if current > observed {
                observed = current;
                deadline = Instant::now() + budget;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        };
        assert_eq!(current_step(), step);
        if step == 2 {
            // Exceed both the configured idle TTL and a full executor sweep.
            // The approved action must still address the original form.
            tokio::time::sleep(Duration::from_secs(22)).await;
        }
        let accepted = response(
            client
                .post(format!("{approvals}/{id}/answer"))
                .bearer_auth(token)
                .header(CONTENT_TYPE, "application/json")
                .body(json!({"approved":true,"remember":false}).to_string()),
            StatusCode::OK,
        )
        .await;
        assert_eq!(accepted["accepted"], true);
    }
    tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            let full = read().await;
            if terminal(&full) {
                assert_eq!(full["status"], "SUCCESS", "{} {full}", slot.lock().unwrap());
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap();
    let state: Value = serde_json::from_str(&slot.lock().unwrap()).unwrap();
    assert_eq!(state["step"], 15);
    assert!(sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM file_owners o JOIN files f ON f.id=o.file_id WHERE o.agent_id=$1 AND f.media_type='image/png' AND 'file://'||f.id::text=$2 AND size_bytes>0)")
        .bind(agent).bind(state["file"].as_str().unwrap()).fetch_one(pool).await.unwrap());
    tokio::time::timeout(Duration::from_secs(8), async {
        while browser::render_browser("action", state["read"].clone(), 65536)
            .await
            .is_ok()
        {
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    })
    .await
    .expect("Work left a browser session open");
    web.abort();
}
