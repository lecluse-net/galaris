//! Test-only Messages endpoint. The bundled CLI still owns the model dialogue.
use std::sync::{Arc, Mutex};

use axum::{
    Json, Router,
    extract::State,
    http::{HeaderMap, StatusCode},
    routing::post,
};
use serde_json::{Value, json};
use tokio::task::JoinHandle;
use url::Url;

pub(crate) enum Reply {
    Text(&'static [&'static str]),
    Tool { name: &'static str, input: Value },
}

struct Script {
    credential: &'static str,
    replies: Vec<Reply>,
    requests: Mutex<Vec<Value>>,
}

pub(crate) struct MockModel {
    pub url: Url,
    script: Arc<Script>,
    server: JoinHandle<()>,
}

impl Drop for MockModel {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl MockModel {
    pub async fn start(credential: &'static str, replies: Vec<Reply>) -> Self {
        let script = Arc::new(Script {
            credential,
            replies,
            requests: Mutex::default(),
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = Url::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
        let app = Router::new()
            .route("/v1/messages", post(generate))
            .route(
                "/v1/messages/count_tokens",
                post(|| async { Json(json!({"input_tokens":11})) }),
            )
            .with_state(script.clone());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self { url, script, server }
    }

    pub fn verify(&self) -> Vec<Value> {
        let requests = self.script.requests.lock().unwrap();
        assert_eq!(requests.len(), self.script.replies.len(), "unexpected generation count");
        requests.clone()
    }
}

async fn generate(
    State(script): State<Arc<Script>>,
    headers: HeaderMap,
    Json(request): Json<Value>,
) -> Result<([(&'static str, &'static str); 1], String), StatusCode> {
    if headers.get("x-api-key").and_then(|v| v.to_str().ok()) != Some(script.credential) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let mut requests = script.requests.lock().unwrap();
    let index = requests.len();
    requests.push(request);
    let request = &requests[index];
    let reply = script.replies.get(index).ok_or(StatusCode::BAD_REQUEST)?;
    let (block, deltas, reason) = match reply {
        Reply::Text(parts) => (
            json!({"type":"text","text":parts.concat()}),
            parts.iter().map(|text| json!({"type":"text_delta","text":text})).collect::<Vec<_>>(),
            "end_turn",
        ),
        Reply::Tool { name, input } => (
            json!({"type":"tool_use","id":format!("toolu_{index}"),"name":name,"input":input}),
            vec![json!({"type":"input_json_delta","partial_json":input.to_string()})],
            "tool_use",
        ),
    };
    let mut message = json!({
        "type":"message","id":format!("msg_{index}"),"role":"assistant",
        "model":request["model"],"content":[],"stop_reason":null,"stop_sequence":null,
        "usage":{"input_tokens":11,"output_tokens":0}
    });
    if request["stream"] != true {
        message["content"] = json!([block]);
        message["stop_reason"] = json!(reason);
        message["usage"]["output_tokens"] = json!(4);
        return Ok(([("content-type", "application/json")], message.to_string()));
    }
    let mut start = block;
    match reply {
        Reply::Text(_) => start["text"] = json!(""),
        Reply::Tool { .. } => start["input"] = json!({}),
    }
    let mut frames = vec![
        json!({"type":"message_start","message":message}),
        json!({"type":"content_block_start","index":0,"content_block":start}),
    ];
    for delta in deltas {
        frames.push(json!({"type":"content_block_delta","index":0,"delta":delta}));
    }
    frames.extend([
        json!({"type":"content_block_stop","index":0}),
        json!({"type":"message_delta","delta":{"stop_reason":reason,"stop_sequence":null},"usage":{"output_tokens":4}}),
        json!({"type":"message_stop"}),
    ]);
    let wire = frames.iter().map(|frame| {
        format!("event: {}\ndata: {frame}\n\n", frame["type"].as_str().unwrap())
    }).collect();
    Ok(([("content-type", "text/event-stream")], wire))
}
