use super::*;

pub(crate) struct Completion {
    id: String,
    created: i64,
    pub stream: bool,
    pub model: String,
    pub conversation: String,
}
impl Completion {
    pub(super) fn new(
        stream: bool,
        janus: bool,
        model: String,
        conversation: Option<String>,
    ) -> Self {
        let prefix = if janus { "janus" } else { "galaris" };
        Self {
            id: format!("chatcmpl-{:.16}", Uuid::new_v4().simple().to_string()),
            created: chrono::Utc::now().timestamp(),
            stream,
            model: if janus { "janus".into() } else { model },
            conversation: conversation
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| format!("{prefix}-{:.12}", Uuid::new_v4().simple().to_string())),
        }
    }
    pub fn json(&self, text: &str) -> Response {
        Json(json!({"id":self.id,"created":self.created,"object":"chat.completion","model":self.model,
            "choices":[{"index":0,"message":{"role":"assistant","content":text,"name":null,"tool_calls":null,"tool_call_id":null},
                "finish_reason":"stop","logprobs":null}],"usage":{"prompt_tokens":0,"completion_tokens":0,"total_tokens":0},
            "conversation_id":self.conversation})).into_response()
    }
    pub fn chunk(&self, delta: Value) -> String {
        let finish = if delta == json!({}) {
            Some("stop")
        } else {
            None
        };
        let conversation = delta.get("role").map(|_| &self.conversation);
        format!(
            "data: {}\n\n",
            json!({"id":self.id,"created":self.created,"object":"chat.completion.chunk","model":self.model,
            "choices":[{"index":0,"delta":delta,"finish_reason":finish}],"conversation_id":conversation})
        )
    }
    pub fn sse(body: axum::body::Body) -> Response {
        (
            [
                ("content-type", "text/event-stream; charset=utf-8"),
                ("cache-control", "no-cache"),
                ("connection", "keep-alive"),
                ("x-accel-buffering", "no"),
            ],
            body,
        )
            .into_response()
    }
    pub(super) fn control(&self, text: &str) -> Response {
        if !self.stream {
            return self.json(text);
        }
        let stream = self.chunk(json!({"role":"assistant"}))
            + &self.chunk(json!({"content":text}))
            + &self.chunk(json!({}))
            + "data: [DONE]\n\n";
        Self::sse(axum::body::Body::from(stream))
    }
}
