use super::*;
use crate::app::chat::{history_router, message_router::tests::session_token};
use axum::response::{IntoResponse, Response};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};

const URI: &str = "ui://garden/calendar";
const HTML: &str = "<main>Calendrier du jardin</main>";
const TOOL: &str = "list_flowers";

fn many_parameters() -> Value {
    Value::Object((0..17).map(|i| (format!("p{i}"), json!(i))).collect())
}

#[derive(Default)]
struct Garden {
    read_only_revoked: AtomicBool,
    malformed: AtomicBool,
    reads: AtomicUsize,
    pause_read: AtomicBool,
    entered: tokio::sync::Notify,
    resume: tokio::sync::Notify,
    calls: AtomicUsize,
}

async fn mcp(State(provider): State<Arc<Garden>>, Json(call): Json<Value>) -> Response {
    let bad = provider.malformed.load(SeqCst);
    let result = match call["method"].as_str().unwrap() {
        "initialize" => {
            assert_eq!(
                call["params"]["capabilities"]["extensions"]["io.modelcontextprotocol/ui"]["mimeTypes"],
                json!(["text/html;profile=mcp-app"])
            );
            json!({"protocolVersion":"2025-11-25","capabilities":{"tools":{},"resources":{}}})
        }
        "notifications/initialized" => return StatusCode::ACCEPTED.into_response(),
        "tools/list" => json!({"tools":[{
            "name":TOOL,"description":"Fleurs de saison",
            "annotations":{"readOnlyHint":!provider.read_only_revoked.load(SeqCst)},
            "_meta":{"ui":{"resourceUri":URI,"visibility":["app","model"]}},
            "inputSchema":{"type":"object","properties":{"month":{"type":"string"}},"additionalProperties":{"type":"integer"}}
        }]}),
        "resources/read" => {
            provider.reads.fetch_add(1, SeqCst);
            if provider.pause_read.load(SeqCst) {
                provider.entered.notify_one();
                provider.resume.notified().await;
            }
            assert_eq!(call["params"]["uri"], URI);
            let mime = if bad {
                "text/plain"
            } else {
                "text/html;profile=mcp-app"
            };
            json!({"contents":[{"uri":URI,"mimeType":mime,"text":HTML}]})
        }
        "tools/call" => {
            let index = provider.calls.fetch_add(1, SeqCst);
            assert_eq!(call["params"]["name"], TOOL);
            let expected = match index {
                0 => many_parameters(),
                1 => json!({"month":"x".repeat(32_001)}),
                2 | 3 => json!({"month":"mai"}),
                _ => panic!("Unexpected tool call"),
            };
            assert_eq!(call["params"]["arguments"], expected);
            let rows = if bad {
                json!([["Lilas"]])
            } else {
                json!([["Lilas", 3]])
            };
            json!({"content":[{"type":"text","text":"private provider note"}],
                "structuredContent":{"table":{"title":"Mai","columns":["Fleur","Nombre"],"rows":rows},
                                     "internal":"private provider state"}})
        }
        _ => return StatusCode::BAD_REQUEST.into_response(),
    };
    Json(json!({"jsonrpc":"2.0","id":call["id"],"result":result})).into_response()
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL after DbAdmin"]
async fn postgres_chat_mcp_apps_reopen_and_filter_only_the_original_live_read_tool() {
    let pool = test_pool().await;
    let room = Fixture::new(&pool).await;
    let (email,agent):(String,i32)=sqlx::query_as(
        "SELECT u.email,m.agent_id FROM users u CROSS JOIN messenger_users m WHERE u.id=$1 AND m.id=$2")
        .bind(room.viewer).bind(room.sender).fetch_one(&pool).await.unwrap();
    let provider = Arc::new(Garden::default());
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", socket.local_addr().unwrap());
    let remote = Router::new()
        .route("/mcp", axum::routing::post(mcp))
        .with_state(provider.clone());
    let upstream = tokio::spawn(async move { axum::serve(socket, remote).await.unwrap() });

    let mut tx = pool.begin().await.unwrap();
    let service:i32=sqlx::query_scalar(
        "INSERT INTO services(code,label,description,connection_schema,mcp_config,conversation_tools)
         VALUES($1,'Garden','','{\"params\":{}}',$2,$3) RETURNING id")
        .bind(format!("garden{agent}"))
        .bind(json!({"type":"http","url":url}))
        .bind(json!({"external":[TOOL]})).fetch_one(&mut *tx).await.unwrap();
    let connection: i32 = sqlx::query_scalar(
        "INSERT INTO connections(agent_id,service_id,active) VALUES($1,$2,true) RETURNING id",
    )
    .bind(agent)
    .bind(service)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let message = room.append(&mut tx, room.sender, false).await;
    let (app, static_table) = (Uuid::new_v4(), Uuid::new_v4());
    let presentation = |id: Uuid, uri: Option<&str>| {
        json!({
            "id":id,"source":"Garden","service_id":service,"connection_id":connection,
            "tool_name":TOOL,"resource_uri":uri,"table":{"title":"Toutes les fleurs","columns":["Fleur"],"rows":[["Lilas"]]}
        })
    };
    sqlx::query("UPDATE messenger_messages SET metadata=$2 WHERE id=$1")
        .bind(message)
        .bind(json!({"sender_id":format!("agent:{agent}"),
            "galaris.mcp-presentations/v1":[presentation(app,Some(URI)),presentation(static_table,None)]}))
        .execute(&mut *tx).await.unwrap();
    tx.commit().await.unwrap();

    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".into());
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let key = params::auth_key(&pool, &encryption).await.unwrap();
    let bearer = session_token(&pool, room.viewer, &email, room.role, &key).await;
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!(
        "http://{}/api/chat/rooms/{}/messages",
        socket.local_addr().unwrap(),
        room.room
    );
    let api = history_router::routes().with_state(AppState {
        pool: pool.clone(),
        encryption: Some(encryption),
        shutdown: CancellationToken::new(),
        secure_cookies: false,
    });
    let server = tokio::spawn(async move { axum::serve(socket, api).await.unwrap() });
    let client = crate::app::llm::provider_resources::client().unwrap();
    let request = async |id: Uuid, view: Uuid, args: Option<Value>, expected: StatusCode| {
        let path = format!("{base}/{id}/mcp-apps/{view}");
        let req = match args {
            None => client.get(path),
            Some(arguments) => client.post(path).json(&json!({"arguments":arguments})),
        };
        let response = req.bearer_auth(&bearer).send().await.unwrap();
        let status = response.status();
        let body = response.json::<Value>().await.unwrap();
        assert_eq!(status, expected, "{body}");
        body
    };
    let filter = || Some(json!({"month":"mai"}));
    request(message, app, None, StatusCode::FORBIDDEN).await;
    request(message, app, filter(), StatusCode::FORBIDDEN).await;
    room.grant("CHAT_SEND", true).await;
    request(Uuid::new_v4(), app, None, StatusCode::NOT_FOUND).await;
    request(message, static_table, None, StatusCode::NOT_FOUND).await;
    let history = client
        .get(&base)
        .bearer_auth(&bearer)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(
        history["items"][0]["mcp_presentations"][0]["resource_uri"],
        URI
    );
    provider.read_only_revoked.store(true, SeqCst);
    request(message, app, None, StatusCode::FORBIDDEN).await;
    request(message, app, filter(), StatusCode::FORBIDDEN).await;
    provider.read_only_revoked.store(false, SeqCst);
    assert_eq!(provider.reads.load(SeqCst), 0);
    assert_eq!(provider.calls.load(SeqCst), 0);
    for args in [many_parameters(), json!({"month":"x".repeat(32_001)})] {
        let response = request(message, app, Some(args), StatusCode::OK).await;
        assert_eq!(response["rows"], json!([["Lilas", 3]]));
    }
    assert_eq!(
        request(message, app, None, StatusCode::OK).await,
        json!({"html":HTML})
    );
    assert_eq!(
        request(message, app, filter(), StatusCode::OK).await,
        json!({"title":"Mai","columns":["Fleur","Nombre"],"rows":[["Lilas",3]]})
    );
    provider.malformed.store(true, SeqCst);
    request(message, app, None, StatusCode::BAD_GATEWAY).await;
    request(message, app, filter(), StatusCode::BAD_GATEWAY).await;
    provider.malformed.store(false, SeqCst);

    // Revocation must commit during network I/O and suppress a late HTML reply.
    provider.pause_read.store(true, SeqCst);
    let revoke = async {
        provider.entered.notified().await;
        room.grant("CHAT_SEND", false).await;
        provider.resume.notify_one();
    };
    let (body, ()) = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        tokio::join!(request(message, app, None, StatusCode::FORBIDDEN), revoke)
    })
    .await
    .unwrap();
    assert!(body.get("html").is_none());
    provider.pause_read.store(false, SeqCst);
    room.grant("CHAT_SEND", true).await;

    // An open card cannot retain permissions revoked on its original account.
    sqlx::query("INSERT INTO connection_function_state(connection_id,function_name,enabled,state,capability_kind)
        VALUES($1,$2,false,'disabled','resource')")
        .bind(connection).bind(URI).execute(&pool).await.unwrap();
    request(message, app, None, StatusCode::FORBIDDEN).await;
    sqlx::query("INSERT INTO connection_function_state(connection_id,function_name,enabled,state,capability_kind)
        VALUES($1,$2,true,'ask','tool')")
        .bind(connection).bind(TOOL).execute(&pool).await.unwrap();
    request(message, app, filter(), StatusCode::FORBIDDEN).await;
    assert_eq!(provider.reads.load(SeqCst), 3);
    assert_eq!(provider.calls.load(SeqCst), 4);
    server.abort();
    upstream.abort();
}
