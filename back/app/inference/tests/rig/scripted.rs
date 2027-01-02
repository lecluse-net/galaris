//! Loopback Chat Completions provider. Rig still builds and consumes the wire dialogue.
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{
    Router,
    body::to_bytes,
    extract::{Request, State},
    http::{Method, StatusCode},
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use tokio::{net::TcpListener, task::JoinHandle, time::timeout};
use tokio_util::sync::CancellationToken;

pub(crate) enum Reply {
    Tools(Vec<(&'static str, &'static str, Value)>),
    Text(&'static [&'static str]),
    Tool {
        id: &'static str,
        name: &'static str,
        arguments: Value,
    },
    Failed(&'static [&'static str]),
}

impl Reply {
    fn stream(&self, model: &str, index: usize) -> Response {
        let chunk = |choices: Value| {
            json!({"id":format!("fixture_{index}"),"object":"chat.completion.chunk",
                "created":1,"model":model,"choices":choices})
        };
        let mut wire = String::new();
        let mut emit = |delta: Value| {
            let frame = chunk(json!([{"index":0,"delta":delta,"finish_reason":null}]));
            wire.push_str(&format!("data: {frame}\n\n"));
        };
        match self {
            Self::Text(parts) | Self::Failed(parts) => {
                for (i, part) in parts.iter().enumerate() {
                    let mut delta = json!({"content":part});
                    if i == 0 {
                        delta["role"] = json!("assistant");
                    }
                    emit(delta);
                }
            }
            Self::Tools(calls) => {
                let calls: Vec<_> = calls.iter().enumerate().map(|(index, (id, name, args))|
                    json!({"index":index,"id":id,"type":"function",
                        "function":{"name":name,"arguments":args.to_string()}})
                ).collect();
                emit(json!({"role":"assistant","tool_calls":calls}));
            }
            Self::Tool { id, name, arguments } => {
                emit(json!({"role":"assistant","tool_calls":[{"index":0,"id":id,
                    "type":"function","function":{"name":name,"arguments":arguments.to_string()}}]}));
            }
        }
        if matches!(self, Self::Failed(_)) {
            // Usage was observed, but there is no finish reason or [DONE].
            let mut usage = chunk(json!([]));
            usage["usage"] = json!({"prompt_tokens":8,"completion_tokens":2,"total_tokens":10});
            let error = json!({"error":{"code":"overloaded_error","message":"Private failure detail"}});
            wire.push_str(&format!("data: {usage}\n\ndata: {error}\n\n"));
        } else {
            let reason = if matches!(self, Self::Tool { .. } | Self::Tools(_)) { "tool_calls" } else { "stop" };
            let mut end = chunk(json!([{"index":0,"delta":{},"finish_reason":reason}]));
            end["usage"] = json!({"prompt_tokens":7,"completion_tokens":3,"total_tokens":10});
            wire.push_str(&format!("data: {end}\n\ndata: [DONE]\n\n"));
        }
        ([("content-type", "text/event-stream")], wire).into_response()
    }
}

pub(crate) struct Exchange {
    matches: Box<dyn Fn(&Value) -> bool + Send>,
    reply: Reply,
}

impl Exchange {
    pub(crate) fn new(check: impl Fn(&Value) -> bool + Send + 'static, reply: Reply) -> Self {
        Self { matches: Box::new(check), reply }
    }
}

struct Script {
    model: &'static str,
    steps: Vec<Exchange>,
    requests: Vec<Value>,
    failure: Option<&'static str>,
}

impl Script {
    fn answer(&mut self, request: Option<Value>) -> Response {
        let index = self.requests.len();
        let error = match (self.failure, self.steps.get(index), request) {
            (Some(error), _, _) => error,
            (_, None, _) => "extra generation",
            (_, _, None) => "invalid provider request",
            (_, Some(step), Some(body)) => {
                if body["model"] == self.model && body["stream"] == true && (step.matches)(&body) {
                    self.requests.push(body);
                    return step.reply.stream(self.model, index);
                }
                "unexpected provider request"
            }
        };
        // A handler runs in another task. Retain the first mismatch even if the
        // client accepts a failure or retries with the expected request.
        self.failure = Some(error);
        StatusCode::BAD_REQUEST.into_response()
    }
}

async fn generate(State(script): State<Arc<Mutex<Script>>>, request: Request) -> Response {
    let body = if request.method() == Method::POST && request.uri() == "/v1/chat/completions" {
        to_bytes(request.into_body(), 1024 * 1024)
            .await
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
    } else {
        None
    };
    script.lock().unwrap().answer(body)
}

pub(crate) struct ScriptedRig {
    pub(crate) base_url: String,
    script: Arc<Mutex<Script>>,
    stop: CancellationToken,
    server: JoinHandle<std::io::Result<()>>,
}

impl ScriptedRig {
    pub(crate) async fn start(model: &'static str, steps: Vec<Exchange>) -> Self {
        // Only one bounded body per expected generation is retained, never headers.
        assert!(steps.len() <= 16);
        let script = Arc::new(Mutex::new(Script {
            model, steps, requests: Vec::new(), failure: None,
        }));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
        let app = Router::new().fallback(generate).with_state(script.clone());
        let stop = CancellationToken::new();
        let shutdown = stop.clone().cancelled_owned();
        let server = tokio::spawn(async move {
            axum::serve(listener, app).with_graceful_shutdown(shutdown).await
        });
        Self { base_url, script, stop, server }
    }

    pub(crate) fn assert_calls(&self, expected: usize) {
        let script = self.script.lock().unwrap();
        assert_eq!(script.failure, None, "after {} generations", script.requests.len());
        assert_eq!(script.requests.len(), expected, "generation count");
    }

    pub(crate) async fn finish(mut self) -> Result<Vec<Value>, &'static str> {
        self.stop.cancel();
        timeout(Duration::from_secs(5), &mut self.server)
            .await
            .expect("scripted provider did not shut down")
            .unwrap()
            .unwrap();
        let mut script = self.script.lock().unwrap();
        if let Some(error) = script.failure {
            return Err(error);
        }
        if script.requests.len() != script.steps.len() {
            return Err("missing generation");
        }
        Ok(std::mem::take(&mut script.requests))
    }
}

impl Drop for ScriptedRig {
    fn drop(&mut self) {
        self.server.abort();
    }
}

#[tokio::test]
async fn scripted_rig_rejects_mismatched_extra_and_missing_generations() {
    let transport = crate::app::inference::transport::provider_transport().unwrap();
    let client = transport.inner().unwrap();
    for (prompts, failure) in [
        (vec!["wrong", "expected"], "unexpected provider request"),
        (vec!["expected", "expected"], "extra generation"),
        (vec![], "missing generation"),
    ] {
        let provider = ScriptedRig::start("fixture", vec![Exchange::new(
            |body| body["messages"][0]["content"] == "expected",
            Reply::Text(&["answer"]),
        )]).await;
        for prompt in prompts {
            let response = client
                .post(format!("{}/chat/completions", provider.base_url))
                .header("content-type", "application/json")
                .body(json!({"model":"fixture","stream":true,
                    "messages":[{"role":"user","content":prompt}]}).to_string())
                .send()
                .await
                .unwrap();
            let _ = response.bytes().await.unwrap();
        }
        assert_eq!(provider.finish().await.unwrap_err(), failure);
    }
}
