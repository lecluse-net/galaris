use super::*;
use crate::app::{documentation::Snapshots, mcp};
use base64::{Engine, engine::general_purpose::STANDARD};
use reqwest::Client;
use std::time::Duration;

const BASE: &str = "http://127.0.0.1:8000/api";

// Only the desktop is synthetic. Use a visible target so a text-only reply
// or an unrelated JPEG cannot satisfy the agent-side assertion.
fn screenshot(session: Uuid) -> Value {
    let pixels = image::RgbImage::from_fn(96, 64, |x, y| {
        if (64..80).contains(&x) && (16..32).contains(&y) {
            image::Rgb([255, 255, 255])
        } else {
            image::Rgb([0, 0, 0])
        }
    });
    let mut jpeg = std::io::Cursor::new(Vec::new());
    pixels.write_to(&mut jpeg, image::ImageFormat::Jpeg).unwrap();
    let info = json!({"session_id":session,"width":96,"height":64,"source_width":96,
        "source_height":64,"geometry_generation":1,"frame":1,"refreshed":true,"uri":null});
    json!({"isError":false,"content":[
        {"type":"text","text":info.to_string()},
        {"type":"image","mimeType":"image/jpeg","data":STANDARD.encode(jpeg.get_ref())}
    ]})
}

async fn desktop(client: Client, relay: Uuid, device: String) {
    let url = format!("{BASE}/services/desktop-mcp/{relay}");
    let session = Uuid::new_v4();
    let mut owner = None;
    let mut calls = Vec::new();
    loop {
        let job: Value = client.post(format!("{url}/poll")).header(DESKTOP, &device)
            .send().await.unwrap().error_for_status().unwrap().json().await.unwrap();
        if job.is_null() {
            continue;
        }
        let message = &job["message"];
        let params = &message["params"];
        let result = match message["method"].as_str().unwrap() {
            "initialize" => json!({"protocolVersion":"2025-11-25","capabilities":{"tools":{}}}),
            "tools/list" => json!({"tools":[
                {"name":"open","inputSchema":{"type":"object","additionalProperties":false}},
                {"name":"screenshot","inputSchema":{"type":"object","required":["session_id"]}},
                {"name":"close","inputSchema":{"type":"object","required":["session_id"]}}
            ]}),
            "tools/call" => {
                let principal = params["_meta"]["galaris.desktop/v1"].as_str().unwrap();
                assert_eq!(principal.len(), 64);
                assert_ne!(principal, "a".repeat(64));
                assert_eq!(owner.get_or_insert_with(|| principal.to_owned()).as_str(), principal);
                let name = params["name"].as_str().unwrap();
                calls.push(name.to_owned());
                if name != "open" {
                    assert_eq!(params["arguments"], json!({"session_id":session}));
                }
                match name {
                    "open" => json!({"content":[{"type":"text","text":json!({
                        "session_id":session,"view_only":true
                    }).to_string()}]}),
                    "screenshot" => screenshot(session),
                    "close" => json!({"content":[{"type":"text","text":"{\"closed\":true}"}]}),
                    _ => panic!("unexpected desktop operation"),
                }
            }
            _ => panic!("unexpected relay message"),
        };
        client.post(format!("{url}/complete")).header(DESKTOP, &device)
            .json(&json!({"request":job["request"],"response":{"result":result}}))
            .send().await.unwrap().error_for_status().unwrap();
        if params["name"] == "close" {
            assert_eq!(calls, ["open", "screenshot", "close"]);
            break;
        }
    }
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and the application's loopback port"]
async fn postgres_services_desktop_vnc_delivers_pixels_once_to_the_authorized_agent()
-> Result<(), Box<dyn std::error::Error>> {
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
    let app = routes().merge(mcp::routes("http://localhost", Snapshots::new(false)))
        .with_state(AppState {
            pool: pool.clone(),
            encryption: Some(key.clone()),
            secure_cookies: false,
            shutdown: CancellationToken::new(),
        });
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let client = Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(15))
        .build()?;
    let relay = Uuid::new_v4();
    let device = "d".repeat(43);
    let registered: Value = client.post(format!("{BASE}/services/desktop-mcp"))
        .bearer_auth(editor).header(DESKTOP, &device)
        .json(&json!({"relay":relay,"label":"vnc"}))
        .send().await?.error_for_status()?.json().await?;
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

    let peer = tokio::spawn(desktop(client.clone(), relay, device));
    tokio::time::timeout(Duration::from_secs(5), async {
        while !sqlx::query_scalar::<_, bool>(
            "SELECT last_seen_at IS NOT NULL FROM desktop_mcp_relays WHERE id=$1",
        ).bind(relay).fetch_one(&pool).await.unwrap() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }).await?;
    let call = async |name: &str, arguments: Value, operation: Uuid| {
        let request = client.post(format!("{BASE}/mcp/{code}")).bearer_auth(&token)
            .header("Accept", "application/json, text/event-stream")
            .header("MCP-Protocol-Version", "2025-11-25")
            .json(&json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{
                "name":name,"arguments":arguments,"_meta":{"galaris.desktop/v1":"a".repeat(64),
                    "galaris.execution/v1":{"operation_id":operation}}
            }}));
        mcp::test_response(request, StatusCode::OK).await["result"].take()
    };
    let opened = call("vnc_open", json!({}), Uuid::new_v4()).await;
    assert_eq!(opened["isError"], false);
    let info: Value = serde_json::from_str(opened["content"][0]["text"].as_str().unwrap())?;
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
    // Keep the device available so an offline peer cannot mask a missing policy check.
    sqlx::query("UPDATE connections SET active=false WHERE id=$1")
        .bind(connection).execute(&pool).await?;
    let denied = call("vnc_screenshot", args.clone(), Uuid::new_v4()).await;
    assert_eq!(denied["isError"], true);
    assert!(!denied.to_string().contains(data));
    sqlx::query("UPDATE connections SET active=true WHERE id=$1")
        .bind(connection).execute(&pool).await?;
    let closed = call("vnc_close", args, Uuid::new_v4()).await;
    assert_eq!(closed["isError"], false);
    tokio::time::timeout(Duration::from_secs(5), peer).await??;
    assert_eq!(sqlx::query_scalar::<_, i64>(
        "SELECT count(*) FROM desktop_mcp_requests WHERE relay_id=$1",
    ).bind(relay).fetch_one(&pool).await?, 0);
    server.abort();
    Ok(())
}
