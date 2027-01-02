use crate::app::inference::rig::ProviderProtocol as _;
use super::*;
use crate::app::{
    documentation::Snapshots,
    inference::contracts::{DriverEvent, InferenceDriver, InferenceRequest},
    inference::rig::{
        ModelDriver, PhysicalCall, RigDriver, RigProtocol, RigProviderSettings, ToolTurn,
        scripted::{Exchange, Reply, ScriptedRig},
    },
    services::providers::mcp,
    services::external_mcp as remote,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use futures_util::{SinkExt, StreamExt};
use reqwest::Client;
use std::time::Duration;
use tokio_tungstenite::{connect_async, tungstenite::Message};

type Peer = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn connect(access: &str, relay: Uuid, token: &str, control: Value) -> (Peer, Value) {
    let (mut socket, _) = connect_async("ws://127.0.0.1:8000/ws/desktop-vnc").await.unwrap();
    let hello = json!({"access":access,"relay":relay,"token":token,"control":control,"cancellation":true});
    socket.send(Message::Text(hello.to_string().into())).await.unwrap();
    let reply = socket.next().await.unwrap().unwrap();
    (socket, serde_json::from_slice(&reply.into_data()).unwrap())
}

const BASE: &str = "http://127.0.0.1:8000/api";

// The target moves after the click. A replayed JPEG cannot prove its effect.
fn screenshot(session: Uuid, clicked: bool) -> Value {
    let left = if clicked { 16 } else { 64 };
    let pixels = image::RgbImage::from_fn(96, 64, |x, y| {
        if (left..left + 16).contains(&x) && (16..32).contains(&y) {
            image::Rgb([255, 255, 255])
        } else {
            image::Rgb([0, 0, 0])
        }
    });
    let mut jpeg = std::io::Cursor::new(Vec::new());
    pixels.write_to(&mut jpeg, image::ImageFormat::Jpeg).unwrap();
    let frame = if clicked { 2 } else { 1 };
    let info = json!({"session_id":session,"width":96,"height":64,"source_width":96,
        "source_height":64,"geometry_generation":1,"frame":frame,
        "refreshed":true,"uri":null});
    json!({"isError":false,"content":[
        {"type":"text","text":info.to_string()},
        {"type":"image","mimeType":"image/jpeg","data":STANDARD.encode(jpeg.get_ref())}
    ]})
}

// Use the worker's transient frame attachment, outside the sealed transcript.
async fn request_click(frame: &Value) -> Value {
    const MODEL: &str = "pixtral-12b";
    let image = &frame["content"][1];
    let metadata = frame["content"][0]["text"].as_str().unwrap();
    let info: Value = serde_json::from_str(metadata).unwrap();
    let data = image["data"].as_str().unwrap();
    let expected = format!("data:image/jpeg;base64,{data}");
    let prompt = format!("Click the center of the white square in this desktop frame. Frame metadata: {metadata}");
    let mut turn = ToolTurn::default();
    turn.definitions.push((
        "vnc_mouse".into(), "Click a pixel".into(),
        json!({"type":"object","properties":{
            "session_id":{"type":"string"},"frame":{"type":"integer"},"geometry_generation":{"type":"integer"},
            "action":{"type":"string"},"x":{"type":"integer"},"y":{"type":"integer"}
        }}),
    ));
    let provider = ScriptedRig::start(MODEL, vec![Exchange::new(
        |_| true,
        Reply::Tool {
            id: "click0001",
            name: "vnc_mouse",
            arguments: json!({
                "session_id":info["session_id"],"action":"click","frame":info["frame"],
                "geometry_generation":info["geometry_generation"],"x":72,"y":24
            }),
        },
    )]).await;
    let driver = RigDriver::new(RigProviderSettings {
        protocol: RigProtocol::for_provider("openai_compatible", Some("mistral")).unwrap(),
        base_url: provider.base_url.clone(),
        api_key: "synthetic-vision-key".into(),
        model: MODEL.into(),
    }).unwrap();
    turn.attach_desktop_frame(STANDARD.decode(data).unwrap()).unwrap();
    let request: InferenceRequest = serde_json::from_value(json!({
        "run_id":Uuid::new_v4(), "llm_id":1, "purpose":"synthetic_desktop",
        "prompt":prompt, "parameters":{"max_output_tokens":256}
    })).unwrap();
    let call = driver.physical_call_for(Uuid::new_v4()).with_tools(turn.clone());
    let events = call.stream(request).collect::<Vec<_>>().await;
    let requests = provider.finish().await.unwrap();
    let body = &requests[0];
    assert_eq!(body["tools"][0]["function"]["name"], "vnc_mouse");
    let messages = body["messages"].as_array().unwrap();
    // Chat providers can encode plain user text as a string or a text part.
    assert!(messages.iter().any(|message| {
        let content = &message["content"];
        message["role"] == "user" && (content == prompt.as_str()
            || content.as_array().is_some_and(|parts| parts.iter().any(|part|
                part["type"] == "text" && part["text"] == prompt.as_str())))
    }), "missing desktop prompt");
    let frame_message = messages.last().unwrap();
    assert_eq!(frame_message["role"], "user");
    let parts = frame_message["content"].as_array().unwrap();
    let images: Vec<_> = parts.iter()
        .filter(|part| part["type"] == "image_url")
        .map(|part| part["image_url"]["url"].as_str())
        .collect();
    assert_eq!(images, [Some(expected.as_str())]);
    let events = events.into_iter().collect::<Result<Vec<_>, _>>().unwrap();
    let Some(DriverEvent::Completed(result)) = events.last() else {
        panic!("missing multimodal completion");
    };
    assert_eq!(result.finish_reason.as_deref(), Some("tool_calls"));
    let mut proposals = events.iter().filter_map(|event| match event {
        DriverEvent::Message(message) if message.tool_arguments.is_some() => Some(message),
        _ => None,
    });
    let proposal = proposals.next().unwrap();
    assert!(proposals.next().is_none());
    assert_eq!(proposal.tool_name.as_deref(), Some("vnc_mouse"));
    assert_eq!(proposal.tool_call_external_id.as_deref(), Some("click0001"));
    let arguments = proposal.tool_arguments.as_ref().unwrap();
    turn.advance(&[("click0001", "vnc_mouse", arguments, String::new(), false)]).unwrap();
    assert!(!turn.checkpoint().unwrap().to_string().contains(data));
    Value::Object(arguments.clone())
}

async fn next_command(socket: &mut Peer) -> Value {
    loop {
        let frame = socket.next().await.unwrap().unwrap();
        let job: Value = serde_json::from_slice(&frame.into_data()).unwrap();
        if job["ping"] != true {
            return job;
        }
        socket.send(Message::Text(json!({"pong":true}).to_string().into())).await.unwrap();
    }
}

async fn desktop(mut socket: Peer, control: Option<(Uuid, String)>) -> Peer {
    let private = control.is_some();
    let mut session = control.as_ref().map_or_else(Uuid::new_v4, |(id, _)| *id);
    let mut owner = control.map(|(_, owner)| owner);
    let mut calls = Vec::new();
    let mut clicked = false;
    loop {
        let job = next_command(&mut socket).await;
        let message = &job["message"];
        let params = &message["params"];
        let result = match message["method"].as_str().unwrap() {
            "initialize" => json!({"protocolVersion":"2025-11-25","capabilities":{"tools":{}}}),
            "tools/list" => json!({"tools":[
                {"name":"open","inputSchema":{"type":"object","additionalProperties":false}},
                {"name":"screenshot","inputSchema":{"type":"object","required":["session_id"]}},
                {"name":"mouse","description":"Click a pixel on the observed desktop.",
                    "inputSchema":{"type":"object","additionalProperties":false,"properties":{
                        "session_id":{"type":"string"},"frame":{"type":"integer"},
                        "geometry_generation":{"type":"integer"},"action":{"enum":["click"],"type":"string"},
                        "x":{"type":"integer"},"y":{"type":"integer"}},
                    "required":["session_id","frame","geometry_generation","action","x","y"]}},
                {"name":"close","inputSchema":{"type":"object","required":["session_id"]}}
            ]}),
            "tools/call" => {
                let principal = params["_meta"]["galaris.desktop/v1"].as_str().unwrap();
                assert_eq!(principal.len(), 64);
                assert_ne!(principal, "a".repeat(64));
                assert_eq!(owner.get_or_insert_with(|| principal.to_owned()).as_str(), principal);
                let name = params["name"].as_str().unwrap();
                calls.push(name.to_owned());
                if matches!(name, "screenshot" | "close") {
                    assert_eq!(params["arguments"], json!({"session_id":session}));
                }
                match name {
                    "open" => json!({"content":[{"type":"text","text":json!({
                        "session_id":session,"view_only":!private && calls.len()==1
                    }).to_string()}]}),
                    "screenshot" => screenshot(session, clicked),
                    "mouse" => {
                        assert!(!clicked, "a repeated operation reached the desktop");
                        assert_eq!(params["arguments"], json!({
                            "session_id":session,"frame":1,"geometry_generation":1,
                            "action":"click","x":72,"y":24
                        }));
                        clicked = true;
                        json!({"content":[{"type":"text","text":json!({
                            "sent":true,"next":"screenshot"
                        }).to_string()}]})
                    }
                    "close" => json!({"content":[{"type":"text","text":"{\"closed\":true}"}]}),
                    _ => panic!("unexpected desktop operation"),
                }
            }
            _ => panic!("unexpected relay message"),
        };
        let reply = json!({"request":job["request"],"response":{"result":result}});
        socket.send(Message::Text(reply.to_string().into())).await.unwrap();
        if params["name"] == "close" {
            if private {
                assert_eq!(calls, ["open", "screenshot", "mouse", "screenshot", "close"]);
                return socket;
            }
            if !clicked {
                assert_eq!(calls, ["open", "screenshot", "close"]);
                owner = None;
                session = Uuid::new_v4();
                continue;
            }
            assert_eq!(calls, ["open", "screenshot", "close", "open", "screenshot", "mouse", "screenshot", "close"]);
            return socket;
        }
    }
}

// Exercise the real private Chat catalogue and the worker's image continuations
// with an image-capable model configured on a local OpenAI-compatible endpoint.
async fn chat_turn(
    state: &AppState, client: &Client, login: &str, agent: i32, room: Uuid,
    socket: Peer, bound: &Value, fail_after_control: bool,
) -> Result<Peer, Box<dyn std::error::Error>> {
    use crate::app::inference::{store::InferenceStore, worker};
    let pool = &state.pool;
    let session = Uuid::new_v4();
    let args = json!({"session_id":session});
    let call = |id, name, arguments| Exchange::new(|_| true, Reply::Tool { id, name, arguments });
    let provider = ScriptedRig::start("desktop-vision", vec![
        call("open", "vnc_open", json!({})),
        call("before", "vnc_screenshot", args.clone()),
        call("click", "vnc_mouse", json!({"session_id":session,"frame":1,
            "geometry_generation":1,"action":"click","x":72,"y":24})),
        call("after", "vnc_screenshot", args.clone()),
        call("close", "vnc_close", args),
        if fail_after_control {
            call("unknown", "unavailable_tool", json!({}))
        } else {
            Exchange::new(|_| true, Reply::Text(&["The square moved."]))
        },
    ]).await;
    sqlx::query("WITH provider AS (
        INSERT INTO llm_providers(name,base_url) VALUES($1,$2) RETURNING id
    ), model AS (
        INSERT INTO llms(llm_provider_id,code,llm_name,label,input_image)
        SELECT id,$1,'desktop-vision','Desktop vision',true FROM provider RETURNING id
    ), profile AS (
        INSERT INTO llm_profiles(code,label,created_at,updated_at,text_low_llm_id)
        SELECT $1,'Desktop',now(),now(),id FROM model RETURNING id
    ) UPDATE agents SET profile_id=profile.id FROM profile WHERE agents.id=$3")
        .bind(format!("desktop-{room}")).bind(&provider.base_url).bind(agent).execute(pool).await?;
    let peer = tokio::spawn(desktop(socket, Some((session, bound["owner"].as_str().unwrap().into()))));
    let reply = client.post(format!("{BASE}/chat/rooms/{room}/messages"))
        .bearer_auth(login).header("X-Galaris-Chat-Desktop", "s".repeat(43))
        .json(&json!({"client_message_id":Uuid::new_v4(),"text":"Click the white square and check where it moved.",
            "expected_deep":false,"work_requested":false})).send().await?;
    assert_eq!(reply.status(), StatusCode::CREATED);
    let (round, attempt): (Uuid, Uuid) = sqlx::query_as(
        "SELECT a.round_id,a.id FROM conversation_round_attempts a
         JOIN conversation_rounds r ON r.id=a.round_id WHERE r.room_id=$1")
        .bind(room).fetch_one(pool).await?;
    if fail_after_control {
        sqlx::query("UPDATE conversation_rounds SET language='fr' WHERE id=$1")
            .bind(round).execute(pool).await?;
    }
    worker::execute(attempt, &InferenceStore::new(pool.clone()), pool,
        state.encryption.as_deref(), &state.shutdown).await.unwrap();
    provider.assert_calls(6);
    let requests = provider.finish().await?;
    for (index, request) in requests.iter().enumerate() {
        let offered = |name: &str| request["tools"].as_array().unwrap().iter()
            .any(|t| t["function"]["name"] == name);
        assert!(offered("vnc_mouse") && offered("vnc_screenshot") && !offered("chat_screenshot"));
        let system = request["messages"].as_array().unwrap().iter()
            .filter(|message| message["role"] == "system")
            .map(|message| message["content"].to_string()).collect::<String>();
        assert_eq!(system.matches("name: galaris-vnc").count(), 1);
        assert!(system.contains("vnc_open") && system.contains("vnc_screenshot"));
        let images = request["messages"].as_array().unwrap().iter()
            .filter_map(|m| m["content"].as_array()).flatten()
            .filter_map(|part| part["image_url"]["url"].as_str()).collect::<Vec<_>>();
        if matches!(index, 2 | 4) {
            let frame = screenshot(session, index == 4);
            assert_eq!(images, [format!("data:image/jpeg;base64,{}", frame["content"][1]["data"].as_str().unwrap())]);
        } else {
            assert!(images.is_empty());
        }
    }
    let status: String = sqlx::query_scalar("SELECT status FROM conversation_rounds WHERE id=$1")
        .bind(round).fetch_one(pool).await?;
    if fail_after_control {
        assert_eq!(status, "ERROR_RESOLVED");
        let failed: (String, i32, String) = sqlx::query_as(
            "SELECT last_error, attempt_count, delivery_state FROM conversation_rounds WHERE id=$1",
        ).bind(round).fetch_one(pool).await?;
        assert_eq!(failed, ("L’opération demandée n’est pas autorisée.".into(), 1, "SKIPPED".into()));
    } else {
        assert_eq!(status, "SUCCEEDED");
    }
    Ok(peer.await?)
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and the application's loopback port"]
async fn postgres_services_desktop_vnc_delivers_pixels_once_to_the_authorized_agent()
-> Result<(), Box<dyn std::error::Error>> {
    desktop_scenario(false).await
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and the application's loopback port"]
async fn postgres_services_desktop_vnc_reports_failure_after_control_without_replay()
-> Result<(), Box<dyn std::error::Error>> {
    desktop_scenario(true).await
}

async fn desktop_scenario(fail_after_control: bool) -> Result<(), Box<dyn std::error::Error>> {
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()").fetch_one(&pool).await?,
        "rust_test"
    );
    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".into());
    let key = Arc::new(Encryption::from_master_key(Some(&master), false)?);
    let editor = web_actor(&pool, &params::auth_key(&pool, &key).await?, "SERVICE_EDIT").await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:8000").await?;
    let state = AppState {
        pool: pool.clone(),
        encryption: Some(key.clone()),
        secure_cookies: false,
        shutdown: CancellationToken::new(),
    };
    let app = routes().merge(mcp::routes("http://localhost", Snapshots::new(false)))
        .merge(crate::desktop_chat_test_routes())
        .with_state(state.clone());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    crate::core::tls::install_default();
    let client = Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(15))
        .build()?;
    let relay = Uuid::new_v4();
    let device = "d".repeat(43);
    let (mut socket, registered) = connect(&editor, relay, &device, Value::Null).await;
    assert_eq!(connect(&editor, relay, &"x".repeat(43), Value::Null).await.1["error"], 403);
    let service = registered["service_id"].as_i64().unwrap() as i32;
    let code = format!("vnc-{}", relay.simple());
    let agent: i32 = sqlx::query_scalar(
        "WITH owner AS (INSERT INTO users(email,hashed_password,is_active)
            VALUES($1,'synthetic',true) RETURNING id),
         title AS (INSERT INTO titles(label,gender) VALUES('Fixture','N') RETURNING id)
         INSERT INTO agents(code,user_id,title_id,first_name,last_name,agent_driver)
         SELECT $2,owner.id,title.id,'Desktop','Observer','internal' FROM owner,title RETURNING id",
    )
    .bind(format!("{code}@example.invalid")).bind(&code).fetch_one(&pool).await?;
    let token = format!("synthetic-{}", Uuid::new_v4().simple());
    sqlx::query("INSERT INTO agent_mcp_tokens(agent_id,token_encrypted,token_hash,enabled,hidden)
        VALUES($1,$2,$3,true,false)")
        .bind(agent).bind(key.encrypt(&token)).bind(digest(&token)).execute(&pool).await?;
    let connection: i32 = sqlx::query_scalar(
        "INSERT INTO connections(agent_id,service_id,active) VALUES($1,$2,true) RETURNING id",
    )
    .bind(agent).bind(service).fetch_one(&pool).await?;

    let user = sqlx::query_scalar::<_, i32>("SELECT user_id FROM agents WHERE id=$1")
        .bind(agent).fetch_one(&pool).await?;
    let mut headers = HeaderMap::new();
    headers.insert("x-desktop-mcp-token", device.parse()?);
    socket.send(Message::Text(json!({"ready":true}).to_string().into())).await?;
    tokio::time::timeout(Duration::from_secs(5), async {
        while !sqlx::query_scalar::<_, bool>(
            "SELECT last_seen_at IS NOT NULL FROM desktop_mcp_relays WHERE id=$1",
        ).bind(relay).fetch_one(&pool).await.unwrap() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }).await?;
    let service_digest: String = sqlx::query_scalar("SELECT service_digest FROM desktop_mcp_relays WHERE id=$1")
        .bind(relay).fetch_one(&pool).await?;
    tokio::time::timeout(Duration::from_secs(12), async {
        let request = || queue::request(&state, relay, &service_digest, Uuid::new_v4(), None);
        let mut stalled = Box::pin(request());
        let old = tokio::select! {
            _ = &mut stalled => panic!("missing pending command"),
            job = next_command(&mut socket) => job["request"].clone(),
        };
        assert!(old.is_string());
        drop(stalled);
        let next = async {
            assert_eq!(next_command(&mut socket).await, json!({"cancel":old}));
            let new = next_command(&mut socket).await;
            assert_ne!(new["request"], old);
            for (id, value) in [(old, "late"), (new["request"].clone(), "current")] {
                let reply = json!({"request":id,"response":{"result":value}});
                socket.send(Message::Text(reply.to_string().into())).await.unwrap();
            }
        };
        let (answer, ()) = tokio::join!(request(), next);
        assert_eq!(answer.unwrap()["result"], "current");
    }).await?;
    let peer = tokio::spawn(desktop(socket, None));
    let endpoint = || {
        client.post(format!("{BASE}/mcp/{code}")).bearer_auth(&token)
            .header("Accept", "application/json, text/event-stream")
            .header("MCP-Protocol-Version", "2025-11-25")
    };
    let check_inventory = async |visible: bool| {
        // The public catalogue can finish before remote discovery. Wait only
        // for first publication. Revocation and private input must be immediate.
        loop {
            let request = endpoint().json(&json!({
                "jsonrpc":"2.0","id":0,"method":"tools/list","params":{}
            }));
            let reply = mcp::test_response(request, StatusCode::OK).await;
            let tools = reply["result"]["tools"].as_array().unwrap();
            let listed = |name: &str| tools.iter().any(|tool| tool["name"] == name);
            assert!(!listed("vnc_mouse"));
            let names = ["vnc_open", "vnc_screenshot", "vnc_close"];
            if visible && !names.iter().any(|name| listed(name)) {
                tokio::time::sleep(Duration::from_millis(20)).await;
                continue;
            }
            for name in names {
                assert_eq!(listed(name), visible, "{name}");
            }
            break;
        }
    };
    tokio::time::timeout(Duration::from_secs(10), check_inventory(true)).await?;
    let call = async |name: &str, arguments: Value, operation: Uuid| {
        let request = endpoint()
            .json(&json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{
                "name":name,"arguments":arguments,"_meta":{"galaris.desktop/v1":"a".repeat(64),
                    "galaris.execution/v1":{"operation_id":operation}}
            }}));
        mcp::test_response(request, StatusCode::OK).await["result"].take()
    };
    let opened = call("vnc_open", json!({}), Uuid::new_v4()).await;
    assert_eq!(opened["isError"], false);
    let info: Value = serde_json::from_str(opened["content"][0]["text"].as_str().unwrap())?;
    assert_eq!(info["view_only"], true);
    let args = json!({"session_id":info["session_id"]});
    let operation = Uuid::new_v4();
    let frame = call("vnc_screenshot", args.clone(), operation).await;
    assert_eq!(frame["isError"], false);
    let metadata: Value = serde_json::from_str(frame["content"][0]["text"].as_str().unwrap())?;
    assert_eq!(metadata["session_id"], info["session_id"]);
    assert_eq!(metadata["refreshed"], true);
    let image = &frame["content"][1];
    assert_eq!(image["type"], "image");
    assert_eq!(image["mimeType"], "image/jpeg");
    let data = image["data"].as_str().unwrap();
    let pixels = image::load_from_memory(&STANDARD.decode(data)?)?.to_luma8();
    assert_eq!(pixels.dimensions(), (96, 64));
    assert!(pixels[(72, 24)][0] > 240 && pixels[(24, 24)][0] < 15);

    let replay = call("vnc_screenshot", args.clone(), operation).await;
    assert_eq!(replay["isError"], true);
    assert!(!replay.to_string().contains(data));
    let receipts: Vec<String> = sqlx::query_scalar(
        "SELECT encrypted_receipt FROM service_action_authorizations
         WHERE connection_id=$1 AND capability_name='screenshot' AND status='completed'",
    ).bind(connection).fetch_all(&pool).await?;
    assert_eq!(receipts.len(), 1);
    let receipt: Value = serde_json::from_str(&key.decrypt(&receipts[0]).unwrap())?;
    assert_eq!(receipt["response"], replay);
    assert!(!receipt.to_string().contains(data));

    assert_eq!(call("vnc_close", args, Uuid::new_v4()).await["isError"], false);
    let room = Uuid::new_v4();
    let tab = Uuid::new_v4();
    let resolve = async |room, tab, headers: &HeaderMap| {
        let mut tx = pool.begin().await.unwrap();
        let grant = remote::desktop::resolve(&mut tx, &key, agent, user, room, tab, Some((relay, headers))).await.unwrap();
        tx.commit().await.unwrap();
        grant
    };
    assert!(resolve(room, tab, &HeaderMap::new()).await.is_none());
    let grant = resolve(room, tab, &headers).await.unwrap();
    assert_ne!(grant.binding(), resolve(Uuid::new_v4(), tab, &headers).await.unwrap().binding());
    assert_ne!(grant.binding(), resolve(room, Uuid::new_v4(), &headers).await.unwrap().binding());
    let private = async |name: &str, args: Value, operation| {
        let found = grant.discover(&pool, name).await;
        let mut tx = pool.begin().await.unwrap();
        let admission = grant.admit(&mut tx, &key, operation, name, args, found).await.unwrap();
        tx.commit().await.unwrap();
        match admission {
            remote::Admission::Replay(value) => value,
            remote::Admission::Dispatch(mut ticket) => {
                let result = ticket.send().await.unwrap();
                let mut tx = pool.begin().await.unwrap();
                let result = grant.finish(ticket, &mut tx, &key, result).await.unwrap().unwrap();
                tx.commit().await.unwrap();
                result
            }
            _ => panic!("missing private dispatch"),
        }
    };
    let opened = private("vnc_open", json!({}), Uuid::new_v4()).await;
    let info: Value = serde_json::from_str(opened["content"][0]["text"].as_str().unwrap())?;
    assert_eq!(info["view_only"], false);
    let args = json!({"session_id":info["session_id"]});
    let frame = private("vnc_screenshot", args.clone(), Uuid::new_v4()).await;
    let click = request_click(&frame).await;
    let click_id = Uuid::new_v4();
    assert_eq!(call("vnc_mouse", click.clone(), click_id).await["isError"], true);
    let sent = private("vnc_mouse", click.clone(), click_id).await;
    assert_eq!(sent["isError"], false);
    let outcome: Value = serde_json::from_str(sent["content"][0]["text"].as_str().unwrap())?;
    assert_eq!(outcome["sent"], true);
    assert_eq!(private("vnc_mouse", click.clone(), click_id).await, sent);

    let after = private("vnc_screenshot", args.clone(), Uuid::new_v4()).await;
    let observed: Value = serde_json::from_str(after["content"][0]["text"].as_str().unwrap())?;
    assert_eq!(observed["frame"], 2);
    let updated = STANDARD.decode(after["content"][1]["data"].as_str().unwrap())?;
    let pixels = image::load_from_memory(&updated)?.to_luma8();
    assert!(pixels[(24, 24)][0] > 240 && pixels[(72, 24)][0] < 15);

    // Keep the device available so an offline peer cannot mask a missing policy check.
    sqlx::query("UPDATE connections SET active=false WHERE id=$1")
        .bind(connection).execute(&pool).await?;
    check_inventory(false).await;
    assert!(resolve(room, tab, &headers).await.is_none());
    let denied = call("vnc_screenshot", args.clone(), Uuid::new_v4()).await;
    assert_eq!(denied["isError"], true);
    assert!(!denied.to_string().contains(data));
    let mut revoked = click;
    revoked["frame"] = observed["frame"].clone();
    assert_eq!(call("vnc_mouse", revoked, Uuid::new_v4()).await["isError"], true);
    sqlx::query("UPDATE connections SET active=true WHERE id=$1")
        .bind(connection).execute(&pool).await?;
    let closed = private("vnc_close", args, Uuid::new_v4()).await;
    assert_eq!(closed["isError"], false);
    tokio::time::timeout(Duration::from_secs(5), peer).await??;
    assert_eq!(sqlx::query_scalar::<_, i64>(
        "SELECT count(*) FROM desktop_mcp_requests WHERE relay_id=$1",
    ).bind(relay).fetch_one(&pool).await?, 0);
    tokio::time::timeout(Duration::from_secs(5), async {
        while sqlx::query_scalar::<_, bool>(
            "SELECT last_seen_at IS NOT NULL FROM desktop_mcp_relays WHERE id=$1",
        ).bind(relay).fetch_one(&pool).await.unwrap() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }).await?;
    // Reconnect as the agent owner in a real web family. The socket must
    // terminate on revocation even without another agent call.
    let role: i32 = sqlx::query_scalar("INSERT INTO roles(code) VALUES($1) RETURNING id")
        .bind(&code).fetch_one(&pool).await?;
    sqlx::query("INSERT INTO role_privileges(role_id,privilege_id)
        SELECT $1,id FROM privileges WHERE code IN ('SERVICE_EDIT','CHAT_SEND','CHAT_ACCESS')")
        .bind(role).execute(&pool).await?;
    sqlx::query("INSERT INTO assignments(user_id,role_id,is_default) VALUES($1,$2,true)")
        .bind(user).bind(role).execute(&pool).await?;
    let family = Uuid::new_v4().to_string();
    sqlx::query("INSERT INTO user_refresh_sessions(user_id,family_id,token_hash,expires_at,created_at)
        VALUES($1,$2,$3,now()+interval '10 minutes',now())")
        .bind(user).bind(&family).bind(digest(&family)).execute(&pool).await?;
    let login = encode(
        &Header::default(),
        &json!({"sub":format!("{code}@example.invalid"),"user_id":user,"role_id":role,
            "session_family":family,"exp":chrono::Utc::now().timestamp()+120}),
        &EncodingKey::from_secret(params::auth_key(&pool, &key).await?.as_bytes()).expect("valid test signing key"),
    )?;
    sqlx::query("INSERT INTO services(code,label,description,connection_schema)
        VALUES ('chat','Chat','','{}') ON CONFLICT(code) DO NOTHING").execute(&pool).await?;
    sqlx::query("WITH account AS (
        INSERT INTO connections(agent_id,service_id,active)
        SELECT $1,id,true FROM services WHERE code='chat' RETURNING id,service_id
    ), identity_row AS (
        INSERT INTO messenger_users(id,service_id,galaris_user_id,external_id,display_name)
        SELECT $2,service_id,$3,'user:' || $3::integer::text,'Fixture' FROM account RETURNING id
    ), direct AS (
        INSERT INTO messenger_rooms(id,connection_id,external_id,label,kind,conversation_type)
        SELECT $4,id,$4::uuid::text,'Fixture','direct','text' FROM account RETURNING id
    ) INSERT INTO messenger_room_users(room_id,user_id,role)
      SELECT direct.id,identity_row.id,'owner' FROM direct,identity_row")
        .bind(agent).bind(Uuid::new_v4()).bind(user).bind(room).execute(&pool).await?;
    sqlx::query("WITH member AS (
        INSERT INTO messenger_users(id,service_id,agent_id,external_id,display_name,is_ai)
        SELECT gen_random_uuid(),id,$1,'agent:' || $1::integer::text,'Observer',true FROM services
        WHERE code='chat' RETURNING id
    ) INSERT INTO messenger_room_users(room_id,user_id,role) SELECT $2,id,'member' FROM member")
        .bind(agent).bind(room).execute(&pool).await?;
    sqlx::query("UPDATE messenger_rooms SET external_id=$2 WHERE id=$1")
        .bind(room).bind(format!("chat:direct:{agent}:{user}:{room}")).execute(&pool).await?;
    // A private Desktop grant must work without configuring an agent account.
    sqlx::query("DELETE FROM connections WHERE id=$1")
        .bind(connection).execute(&pool).await?;
    let scope = |room: Uuid| json!({"agent":agent,"room":room,"key":"s".repeat(43)});
    assert_eq!(connect(&login, relay, &device, scope(Uuid::new_v4())).await.1["error"], 403);
    let (mut socket, bound) = connect(&login, relay, &device, scope(room)).await;
    assert_eq!(bound["owner"].as_str().unwrap().len(), 64);
    // Hold the room as a concurrent message post does. The heartbeat must
    // leave the session readable until that post has recorded its source.
    let mut posting = pool.begin().await?;
    assert!(crate::app::services::providers::messenger::native_input::lock_post_target(&mut posting, room, user)
        .await.unwrap().is_some());
    socket.send(Message::Text(json!({"ready":true}).to_string().into())).await?;
    tokio::time::timeout(Duration::from_secs(10), async {
        while !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM pg_locks WHERE NOT granted
             AND pg_backend_pid()=ANY(pg_blocking_pids(pid)))",
        ).fetch_one(&mut *posting).await.unwrap() {
            tokio::task::yield_now().await;
        }
    }).await?;
    sqlx::query("SELECT id FROM chat_desktop_screen_sessions
        WHERE user_id=$1 AND web_family=$2 AND control_binding IS NOT NULL FOR SHARE NOWAIT")
        .bind(user).bind(&family).fetch_one(&mut *posting).await?;
    posting.rollback().await?;
    let mut socket = Box::pin(chat_turn(&state, &client, &login, agent, room, socket, &bound, fail_after_control)).await?;
    assert!(!sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT FROM connections WHERE agent_id=$1 AND service_id=$2)",
    ).bind(agent).bind(service).fetch_one(&pool).await?);
    sqlx::query("INSERT INTO connections(agent_id,service_id,active) VALUES($1,$2,false)")
        .bind(agent).bind(service).execute(&pool).await?;
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let frame = socket.next().await.unwrap().unwrap();
            let reply: Value = serde_json::from_slice(&frame.into_data()).unwrap();
            if reply["error"] == 403 { break; }
            assert_eq!(reply["ping"], true);
            socket.send(Message::Text(json!({"pong":true}).to_string().into())).await.unwrap();
        }
    }).await?;
    assert!(!sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT FROM chat_desktop_screen_sessions WHERE web_family=$1)",
    ).bind(family).fetch_one(&pool).await?);
    server.abort();
    Ok(())
}
