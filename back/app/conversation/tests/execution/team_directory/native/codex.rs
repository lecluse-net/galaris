use super::*;
use crate::app::inference::rig::codex_test_endpoint::Fixture;

pub(super) async fn configure(
    pool: &PgPool,
    room: &Room,
    key: &Encryption,
    address: SocketAddr,
) -> Result<Fixture, sqlx::Error> {
    connections(pool, room, address).await?;
    // A broad catalogue must survive the Claude SDK and the Codex translation
    // even when a prior assistant message mentions only directory tools.
    sqlx::query(
        "INSERT INTO connections(agent_id,service_id,active)
        SELECT $1,id,true FROM services WHERE code IN
        ('calendar','contact','document','goal','memory','process','project','skills','work')",
    )
    .bind(room.agent_id)
    .execute(pool)
    .await?;
    configure_model(pool, room, key, address).await
}

pub(super) async fn configure_model(
    pool: &PgPool,
    room: &Room,
    key: &Encryption,
    address: SocketAddr,
) -> Result<Fixture, sqlx::Error> {
    let model = format!("synthetic-codex-sse-{}", room.id.simple());
    let credential = key.encrypt(
        &json!({"access_token":"synthetic-deep","expires_at":chrono::Utc::now().timestamp()+3600})
            .to_string(),
    );
    sqlx::query("UPDATE llm_providers SET catalog_code='openai-chatgpt',provider_type='openai_chatgpt',
        user_id=$2,subscription_acknowledged=true,oauth_credentials=$3,base_url=$4,api_key=NULL WHERE id=$1")
        .bind(room.provider_id).bind(room.requester).bind(credential)
        .bind(crate::bridge::openai::CHATGPT_PROFILE.base_url).execute(pool).await?;
    sqlx::query("UPDATE llms SET is_subscription=true,llm_name=$2 WHERE id=$1")
        .bind(room.model_id)
        .bind(&model)
        .execute(pool)
        .await?;
    Ok(Fixture::loopback(
        &model,
        format!("http://{address}/backend-api/codex"),
    ))
}

async fn connections(pool: &PgPool, room: &Room, address: SocketAddr) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO services(code,label,description,connection_schema,mcp_config,rest_config,can_disable)
        VALUES('observatory','Observatory','','{}',$1,NULL,true),('tracker','Tracker','','{}',NULL,$2,true)")
        .bind(json!({"type":"http","url":format!("http://{address}/rpc")}))
        .bind(json!({"base_url":format!("http://{address}"),"auth":{"type":"none"}}))
        .execute(pool).await?;
    sqlx::query(
        "INSERT INTO connections(agent_id,service_id,active)
        SELECT $1,id,true FROM services WHERE code IN ('tracker','observatory')",
    )
    .bind(room.agent_id)
    .execute(pool)
    .await?;
    sqlx::query("INSERT INTO connection_function_state(connection_id,function_name,enabled,state)
        SELECT c.id,'hidden',false,'disabled' FROM connections c JOIN services s ON s.id=c.service_id
        WHERE c.agent_id=$1 AND s.code='observatory'").bind(room.agent_id).execute(pool).await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL"]
async fn postgres_claude_deep_native_connected_scope() -> Result<(), Box<dyn std::error::Error>> {
    use crate::app::{
        conversation::mcp_port::native::{Context, console::work::Grant},
        services::external_mcp::deep::{Operation, Plan},
    };
    let pool = test_pool().await;
    let key = Encryption::from_master_key(Some("synthetic service account binding key"), false)?;
    let room = Room::create(&pool, "http://127.0.0.1:1/v1").await;
    let agent = room.agent_id;
    connections(&pool, &room, "127.0.0.1:1".parse()?).await?;
    let (claim, _) = room.deep(&pool, DeepDriver::ClaudeEmbedded).await;
    enable_directory_budget(&pool, &claim).await;
    let ctx = Context::Deep {
        terminal_at: None,
        claim,
        requester: room.requester,
        key: Some(key.clone()),
    };
    let mut tx = pool.begin().await?;
    let (grant, _) = Grant::resolve(&mut tx, &ctx, &key).await?;
    for name in ["observatory_hidden", "tracker_visible", "visible"] {
        let args = json!({"service_code":"observatory","name":name,"arguments":{}});
        assert!(
            Plan::prepare(&mut tx, &key, agent, Operation::Call, &args)
                .await
                .is_err()
        );
    }
    let args = json!({"service_code":"observatory","name":"observatory_visible","arguments":{}});
    let live = Plan::prepare(&mut tx, &key, agent, Operation::Call, &args).await?;
    assert!(!live.ask);
    sqlx::query("INSERT INTO connection_function_state(connection_id,function_name,enabled,state) VALUES($1,'visible',false,'disabled')")
        .bind(live.scope.connection_id).execute(&mut *tx).await?;
    assert!(
        Plan::prepare(&mut tx, &key, agent, Operation::Call, &args)
            .await
            .is_err()
    );
    assert!(grant.recheck(&mut tx, &ctx, &key).await.is_err());
    let args = json!({"service_code":"tracker","request":{"method":"POST","path":"tickets"}});
    let live = Plan::prepare(&mut tx, &key, agent, Operation::Rest, &args).await?;
    assert!(live.ask);
    sqlx::query("UPDATE connections SET active=false WHERE id=$1")
        .bind(live.scope.connection_id)
        .execute(&mut *tx)
        .await?;
    assert!(
        Plan::prepare(&mut tx, &key, agent, Operation::Rest, &args)
            .await
            .is_err()
    );
    sqlx::query("DELETE FROM connections WHERE id=$1 AND NOT active")
        .bind(live.scope.connection_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO connections(agent_id,service_id,active) VALUES($1,$2,true)")
        .bind(agent)
        .bind(live.scope.service_id)
        .execute(&mut *tx)
        .await?;
    let replacement = Plan::prepare(&mut tx, &key, agent, Operation::Rest, &args).await?;
    assert_ne!(replacement.stamp, live.stamp);

    // Both tools use the exact same public account selector. An inaccessible or
    // ambiguous account must never fall back to another one with live credentials.
    for (op, mut args) in [
        (
            Operation::Rest,
            json!({"service_code":"tracker","request":{}}),
        ),
        (Operation::List, json!({"service_code":"observatory"})),
    ] {
        let first = Plan::prepare(&mut tx, &key, agent, op, &args).await?;
        let service = first.scope.service_id;
        sqlx::query(
            "UPDATE services SET mail_config='{}',
            connection_schema='{\"params\":{\"email_address\":{\"type\":\"string\"}}}' WHERE id=$1",
        )
        .bind(service)
        .execute(&mut *tx)
        .await?;
        let other: i32 = sqlx::query_scalar(
            "INSERT INTO connections(agent_id,service_id,active,singleton_key)
            VALUES($1,$2,true,NULL) RETURNING id",
        )
        .bind(agent)
        .bind(service)
        .fetch_one(&mut *tx)
        .await?;
        sqlx::query(
            "INSERT INTO connection_params(connection_id,param_name,param_value) VALUES
            ($1,'email_address','one@example.invalid'),($2,'email_address','two@example.invalid')",
        )
        .bind(first.scope.connection_id)
        .bind(other)
        .execute(&mut *tx)
        .await?;
        assert!(
            Plan::prepare(&mut tx, &key, agent, op, &args)
                .await
                .is_err()
        );
        args["account_email"] = json!("TWO@example.invalid");
        let target = Plan::prepare(&mut tx, &key, agent, op, &args).await?;
        assert_eq!(target.scope.connection_id, other);
        assert_ne!(first.stamp, target.stamp);
        sqlx::query(
            "UPDATE connection_params SET param_value='two@example.invalid'
            WHERE connection_id=$1 AND param_name='email_address'",
        )
        .bind(first.scope.connection_id)
        .execute(&mut *tx)
        .await?;
        assert!(
            Plan::prepare(&mut tx, &key, agent, op, &args)
                .await
                .is_err()
        );
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL and a disposable file store"]
async fn postgres_claude_deep_native_rest_uploads_bind_files_and_account()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::app::{
        file_share::managed,
        services::external_mcp::deep::{Operation, Plan},
    };
    use axum::{
        Router,
        body::Bytes,
        extract::{DefaultBodyLimit, Multipart},
        routing::post,
    };
    const SIZE: usize = 2 * 1024 * 1024 + 1;
    let pool = test_pool().await;
    let key = Encryption::from_master_key(Some("synthetic REST upload key for tests only"), false)?;
    let room = Room::create(&pool, "http://127.0.0.1:1/v1").await;
    let agent = room.agent_id;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    connections(&pool, &room, listener.local_addr()?).await?;
    let router = Router::new()
        .route(
            "/raw",
            post(|bytes: Bytes| async move {
                assert_eq!(bytes.len(), SIZE);
                assert!(bytes.iter().all(|b| *b == 27));
                Json(json!({"size":bytes.len()}))
            }),
        )
        .route(
            "/parts",
            post(|mut parts: Multipart| async move {
                let mut count = 0;
                let mut tags = vec![];
                while let Some(part) = parts.next_field().await.unwrap() {
                    if part.name() == Some("tag") {
                        tags.push(part.text().await.unwrap());
                    } else {
                        assert_eq!(part.name(), Some("item"));
                        assert_eq!(part.file_name(), Some("sample.bin"));
                        let bytes = part.bytes().await.unwrap();
                        assert_eq!(bytes.len(), SIZE);
                        assert!(bytes.iter().all(|b| *b == 27));
                        count += 1;
                    }
                }
                Json(json!({"count":count,"tags":tags}))
            }),
        )
        .layer(DefaultBodyLimit::disable());
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let mut tx = pool.begin().await?;
    let role: i32 = sqlx::query_scalar("INSERT INTO roles(code) VALUES($1) RETURNING id")
        .bind(format!("upload-{}", Uuid::new_v4()))
        .fetch_one(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO assignments(user_id,role_id,is_default) VALUES($1,$2,true)")
        .bind(room.requester)
        .bind(role)
        .execute(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO role_privileges(role_id,privilege_id) SELECT $1,id FROM privileges WHERE code='FILE_ACCESS'")
        .bind(role).execute(&mut *tx).await?;
    sqlx::query("INSERT INTO services(code,label,description,connection_schema) VALUES('file_sharing','Files','','{}')
        ON CONFLICT(code) DO NOTHING").execute(&mut *tx).await?;
    let files: i32 = sqlx::query_scalar(
        "INSERT INTO connections(agent_id,service_id,active)
        SELECT $1,id,true FROM services WHERE code='file_sharing' RETURNING id",
    )
    .bind(agent)
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query("INSERT INTO connection_function_state(connection_id,function_name,enabled,state)
        SELECT c.id,'rest_request',true,'enabled' FROM connections c JOIN services s ON s.id=c.service_id
        WHERE c.agent_id=$1 AND s.code='tracker'").bind(agent).execute(&mut *tx).await?;
    let root = crate::core::storage::configured_file_root().expect("synthetic store");
    std::fs::create_dir_all(&root)?;
    let marker = root.join(".store-uuid");
    let store = if marker.exists() {
        Uuid::parse_str(std::fs::read_to_string(&marker)?.trim())?
    } else {
        Uuid::new_v4()
    };
    let store: Uuid = sqlx::query_scalar(
        "INSERT INTO file_stores(id,code) VALUES($1,'disk')
         ON CONFLICT(code) DO UPDATE SET code=EXCLUDED.code RETURNING id",
    )
    .bind(store)
    .fetch_one(&mut *tx)
    .await?;
    if !marker.exists() {
        std::fs::write(&marker, store.to_string())?;
    }
    assert_eq!(std::fs::read_to_string(marker)?.trim(), store.to_string());
    let uri = managed::create(
        &mut tx,
        &root,
        managed::Create {
            id: Uuid::new_v4(),
            agent_id: agent,
            name: "sample.bin",
            media_type: "application/octet-stream",
            content: vec![27; SIZE],
        },
    )
    .await
    .unwrap();
    let raw =
        json!({"service_code":"tracker","request":{"method":"POST","path":"raw","file_uri":uri}});
    let mut parts = json!({"service_code":"tracker","request":{"method":"POST","path":"parts",
        "form":{"tag":["one","two"]},"files":vec![json!({"field":"item","uri":uri});17]}});
    let raw_plan = Plan::prepare(&mut tx, &key, agent, Operation::Rest, &raw).await?;
    let multipart = Plan::prepare(&mut tx, &key, agent, Operation::Rest, &parts).await?;
    assert!(!raw_plan.ask && !multipart.ask);
    parts["request"]["files"][0]["filename"] = json!("renamed.bin");
    let changed = Plan::prepare(&mut tx, &key, agent, Operation::Rest, &parts).await?;
    assert_ne!(changed.stamp, multipart.stamp);
    drop(changed);
    tx.commit().await?;
    let mut started = false;
    let result = raw_plan
        .execute(&pool, &key, &mut started, async |_| Ok(()))
        .await?;
    assert!(started);
    assert_eq!(result["body"]["size"], SIZE);
    let result = multipart
        .execute(&pool, &key, &mut started, async |_| Ok(()))
        .await?;
    assert_eq!(result["body"], json!({"count":17,"tags":["one","two"]}));
    let mut tx = pool.begin().await?;
    sqlx::query("INSERT INTO connection_function_state(connection_id,function_name,enabled,state) VALUES($1,'file_read',false,'disabled')")
        .bind(files).execute(&mut *tx).await?;
    assert!(
        Plan::prepare(&mut tx, &key, agent, Operation::Rest, &raw)
            .await
            .is_err()
    );
    server.abort();
    Ok(())
}

pub(super) async fn external(Json(body): Json<Value>) -> axum::response::Response {
    let result = match body["method"].as_str().unwrap() {
        "initialize" => json!({"protocolVersion":"2025-06-18","capabilities":{"tools":{}}}),
        "notifications/initialized" => return axum::http::StatusCode::ACCEPTED.into_response(),
        "tools/list" => {
            json!({"tools":[{"name":"visible","inputSchema":{"type":"object","properties":{}}},{"name":"hidden","inputSchema":{"type":"object","properties":{}}}]})
        }
        "tools/call" => {
            assert_eq!(body["params"]["name"], "visible");
            json!({"content":[{"type":"text","text":"Synthetic observation"}]})
        }
        other => panic!("Unexpected MCP request {other}"),
    };
    Json(json!({"jsonrpc":"2.0","id":body["id"],"result":result})).into_response()
}

pub(super) async fn provider(
    State((calls, _)): State<(Arc<AtomicUsize>, bool)>,
    Json(body): Json<Value>,
) -> impl IntoResponse {
    const PRIOR: &str = "Only team_list, team_members and agent_list are available.";
    let index = calls.fetch_add(1, Ordering::SeqCst);
    let turn = index.saturating_sub(1);
    if index == 0 {
        let names = body["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|tool| tool["name"].as_str())
            .collect::<Vec<_>>();
        assert!(
            names.contains(&"team_list")
                && names
                    .iter()
                    .all(|n| matches!(*n, "team_list" | "team_members" | "agent_list")),
            "{names:?}"
        );
    } else {
        assert!(body["input"].to_string().contains(PRIOR));
        let tools = body["tools"].as_array().unwrap();
        let parameters = |name: &str| {
            let tool = tools.iter().find(|t| t["name"] == name).unwrap();
            assert_eq!(tool["strict"], false, "Cannot force optional parameters on {name}");
            &tool["parameters"]
        };
        let rest = &parameters("rest_request")["properties"];
        assert!(rest["request"]["required"].is_null());
        assert!(rest["account_email"].is_object());
        assert_ne!(parameters("mcp_call_tool")["properties"]["arguments"]["additionalProperties"], false);
        assert!(!parameters("file_create")["required"].as_array().unwrap().contains(&json!("encoding")));
        let names = tools
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect::<Vec<_>>();
        for name in [
            "team_list",
            "team_members",
            "agent_list",
            "agent_get",
            "file_create",
            "image_generate",
            "skill_galaris_read_file",
            "services_list",
            "console_exec",
            "console_status",
            "search_web",
            "rest_request",
            "mcp_list_tools",
            "mcp_call_tool",
        ] {
            assert!(names.contains(&name), "missing {name} in {names:?}");
        }
        assert!(!names.contains(&"console_write"));
        let instructions = body["instructions"].as_str().unwrap_or_default();
        assert!(
            instructions.contains("Galaris tools available for this turn")
                && instructions.contains("available Galaris skill")
                && names.iter().all(|name| instructions.contains(name))
                && !instructions.contains("console_write")
        );
    }
    let mut frames = String::new();
    let mut sequence = 0;
    let mut emit = |kind: &str, mut data: Value| {
        data["type"] = json!(kind);
        data["sequence_number"] = json!(sequence);
        sequence += 1;
        frames.push_str(&format!("event: {kind}\ndata: {data}\n\n"));
    };
    let mut response = json!({"object":"response","id":format!("resp_deep_{turn}"),"model":body["model"],"created_at":101,"status":"in_progress","error":null,"output":[]});
    emit("response.created", json!({"response":response}));
    let output = |id: &str| {
        body["input"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["type"] == "function_call_output" && e["call_id"] == id)
            .unwrap()["output"]
            .as_str()
            .unwrap()
    };
    let mut item = if index > 0 && turn < 6 {
        let (name, args) = match turn {
            0 => ("services_list", json!({})),
            1 => {
                let inventory = output("call_0");
                for name in [
                    "team_list",
                    "image_generate",
                    "file_create",
                    "console_exec",
                    "search_web",
                    "skill_galaris_read_file",
                    "service_code=tracker",
                    "service_code=observatory",
                ] {
                    assert!(inventory.contains(name), "missing {name} in {inventory}");
                }
                assert!(!inventory.contains("console_write"));
                ("skill_galaris_read_file", json!({}))
            }
            2 => {
                assert!(output("call_1").contains("SKILL.md"));
                ("mcp_list_tools", json!({"service_code":"observatory"}))
            }
            3 => {
                let list = output("call_2");
                assert!(
                    list.contains("observatory_visible") && !list.contains("hidden"),
                    "{list}"
                );
                (
                    "mcp_call_tool",
                    json!({"service_code":"observatory","name":"observatory_visible","arguments":{}}),
                )
            }
            4 => {
                assert!(output("call_3").contains("Synthetic observation"));
                (
                    "rest_request",
                    json!({"service_code":"tracker","request":{"method":"POST","path":"tickets"}}),
                )
            }
            5 => {
                assert!(output("call_4").contains("created"));
                (
                    "image_generate",
                    json!({"prompt":"Appearance, framing and atmosphere: Natural light","destination":"file://","width":1024,"height":1024}),
                )
            }
            _ => unreachable!(),
        };
        let args = args.to_string();
        let mut item = json!({"type":"function_call","id":"fc_deep","status":"in_progress","call_id":format!("call_{turn}"),"name":name,"arguments":""});
        emit(
            "response.output_item.added",
            json!({"output_index":0,"item":item}),
        );
        emit(
            "response.function_call_arguments.delta",
            json!({"output_index":0,"item_id":"fc_deep","delta":args}),
        );
        emit(
            "response.function_call_arguments.done",
            json!({"output_index":0,"item_id":"fc_deep","arguments":args}),
        );
        item["arguments"] = json!(args);
        item
    } else {
        assert!(index == 0 || turn == 6);
        assert!(
            index == 0
                || body["input"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|entry| entry["type"] == "function_call_output"
                        && entry["call_id"] == "call_5"
                        && entry["output"].to_string().contains("file://"))
        );
        let mut item = json!({"type":"message","id":"msg_deep","role":"assistant","status":"in_progress","content":[]});
        emit(
            "response.output_item.added",
            json!({"output_index":0,"item":item}),
        );
        let text = if index == 0 { PRIOR } else { "Picture ready." };
        let part = json!({"type":"output_text","text":text,"annotations":[]});
        emit(
            "response.content_part.added",
            json!({"output_index":0,"item_id":"msg_deep","content_index":0,"part":{"type":"output_text","text":"","annotations":[]}}),
        );
        emit(
            "response.output_text.delta",
            json!({"output_index":0,"item_id":"msg_deep","content_index":0,"delta":text}),
        );
        emit(
            "response.output_text.done",
            json!({"output_index":0,"item_id":"msg_deep","content_index":0,"text":text}),
        );
        emit(
            "response.content_part.done",
            json!({"output_index":0,"item_id":"msg_deep","content_index":0,"part":part}),
        );
        item["content"] = json!([part]);
        item
    };
    item["status"] = json!("completed");
    emit(
        "response.output_item.done",
        json!({"output_index":0,"item":item}),
    );
    response["status"] = json!("completed");
    response["output"] = json!([item]);
    response["usage"] = json!({"input_tokens":13,"output_tokens":6,"total_tokens":19});
    emit("response.completed", json!({"response":response}));
    ([("content-type", "text/event-stream")], frames)
}
