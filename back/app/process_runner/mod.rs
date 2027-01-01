//! The server transports a frozen activity. Only the dedicated sandbox
//! interprets its source. Its response is untrusted, including diagnostics.
use crate::app::process::capabilities::{CODE, CODE_ORIGIN, CodeAction, CodeRequest, Observation, Program};
use reqwest::{Client, Method};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use url::Url;
use uuid::Uuid;

const LIMIT: usize = 2_000_000;

struct Runner {
    origin: Url,
    token: String,
}

pub fn subscribe() {
    CODE_ORIGIN.subscribe(|()| Box::pin(async {
        Runner::configured().map(|runner| runner.identity())
    })).expect("unique code origin responder");
    CODE.subscribe(|request| Box::pin(dispatch(request)))
        .expect("unique code execution responder");
}

async fn dispatch(request: CodeRequest) -> Observation {
    let Some(runner) = Runner::configured().filter(|r| r.identity() == request.origin) else {
        return Observation::Unavailable;
    };
    let (method, payload, call) = match request.action {
        CodeAction::Execute(program) => {
            let Some(bytes) = encode(program) else { return Observation::Rejected; };
            (Method::PUT, Some(bytes), None)
        }
        CodeAction::Reply { call, payload } => {
            let Some(bytes) = reply_bytes(&payload) else { return Observation::Invalid; };
            (Method::PUT, Some(bytes), Some(call))
        },
        CodeAction::Observe => (Method::GET, None, None),
        CodeAction::Cancel => (Method::DELETE, None, None),
    };
    runner.request(request.invocation, method, payload, call).await
}

impl Runner {
    fn configured() -> Option<Self> {
        Self::new(
            &std::env::var("PROCESS_PYTHON_RUNNER_URL").ok()?,
            std::env::var("PROCESS_PYTHON_RUNNER_TOKEN").ok()?,
        )
    }

    fn new(raw: &str, token: String) -> Option<Self> {
        let origin = Url::parse(raw).ok()?;
        crate::core::outbound_https::validate_url(&origin).ok()?;
        if origin.path() != "/" || origin.query().is_some()
            || raw.contains(['@', '\\']) || raw.chars().any(char::is_whitespace)
            || token.len() < 32 || !token.bytes().all(|b| b.is_ascii_graphic())
        {
            return None;
        }
        Some(Self { origin, token })
    }

    fn identity(&self) -> String {
        hex::encode(Sha256::digest(self.origin.as_str()))
    }

    async fn request(
        &self,
        id: Uuid,
        method: Method,
        payload: Option<Vec<u8>>,
        call: Option<Uuid>,
    ) -> Observation {
        // This is a private, operator-provisioned origin. No URL, credential,
        // proxy or redirect can be selected by a Process or a returned frame.
        let mut url = self.origin.clone();
        let path = format!("/v1/invocations/{id}");
        url.set_path(&call.map_or_else(|| path.clone(), |call| format!("{path}/calls/{call}")));
        crate::core::tls::install_default();
        let Ok(client) = Client::builder()
            .https_only(true).no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .build() else { return Observation::Unavailable };
        let mut request = client.request(method, url)
            .bearer_auth(&self.token)
            .header("Accept-Encoding", "identity");
        if let Some(bytes) = payload {
            request = request.header("Content-Type", "application/json").body(bytes);
        }
        let Ok(mut response) = request.send().await else { return Observation::Unavailable };
        match response.status().as_u16() {
            200 => (),
            429 => return Observation::Capacity,
            502..=504 => return Observation::Unavailable,
            _ => return Observation::Invalid,
        }
        if response.headers().get("content-encoding").is_some_and(|s| s != "identity") {
            return Observation::Invalid;
        }
        let mut bytes = Vec::new();
        loop {
            match response.chunk().await {
                Ok(Some(chunk)) if bytes.len() + chunk.len() <= LIMIT => bytes.extend_from_slice(&chunk),
                Ok(Some(_)) => return Observation::Invalid,
                Ok(None) => break,
                Err(_) => return Observation::Unavailable,
            }
        }
        observation(id, &bytes)
    }
}

fn observation(id: Uuid, bytes: &[u8]) -> Observation {
    let Ok(mut frame) = serde_json::from_slice::<Value>(bytes) else { return Observation::Invalid };
    if frame["invocation_id"] != json!(id) {
        return Observation::Invalid;
    }
    match (frame["status"].as_str(), frame["stopped"].as_bool()) {
        (Some("running"), Some(false)) if frame["capability_call"].is_object() => {
            let call = frame["capability_call"].take();
            if call.as_object().is_some_and(|m| m.len() == 3)
                && ["id", "handle"].into_iter().all(|key| {
                    call[key]
                        .as_str()
                        .is_some_and(|s| Uuid::parse_str(s).is_ok_and(|id| id.to_string() == s))
                })
                && call["arguments"].is_object()
            {
                Observation::Call(call)
            } else {
                Observation::Invalid
            }
        }
        _ if !frame["capability_call"].is_null() => Observation::Invalid,
        (Some("unknown"), Some(false)) => Observation::Unknown,
        (Some("running"), Some(false)) => Observation::Running,
        (Some("success"), Some(true)) => Observation::Stopped(Some(frame["result"].take())),
        (Some("cancelled" | "error"), Some(true)) => Observation::Stopped(None),
        _ => Observation::Invalid,
    }
}


fn encode(program: Program) -> Option<Vec<u8>> {
    let Program { source: code, phase, input, handles, files, dataset } = program;
    // The supervisor accepts at most sixteen invocation-scoped handles.
    if handles.len() > 16 { return None; }
    let (phase, source, values) = match phase.as_str() {
        "preprocess" => ("activity", format!("{code}\noutput = input\noutput_files = input_files\n"), input),
        "postprocess" => ("activity", format!("{code}\noutput = data\noutput_files = files\n"), input),
        phase if dataset => {
            let dataset = input.as_object()?;
            // Keep values in JSON. Only simple identifiers become local parameters.
            let mut parameters = String::from("dataset");
            let mut arguments = String::from("dataset");
            for name in dataset.keys().filter(|name| parameter(name)) {
                parameters.push_str(&format!(", {name}"));
                arguments.push_str(&format!(", dataset['{name}']"));
            }
            let body = code.replace('\n', "\n    ");
            let scope = if phase == "activity" { "    global output_files\n" } else { "" };
            let source = format!("def _galaris_activity({parameters}):\n{scope}    {body}\n\noutput = _galaris_activity({arguments})\n");
            let mut values = json!({"dataset":dataset});
            if phase == "activity" {
                values["input_files"] = json!(files);
                values["output_files"] = json!([]);
            }
            (phase, source, values)
        }
        phase => (phase, code, json!({"input":input,"input_files":files,"output":{},"output_files":[]})),
    };
    if source.chars().count() > 200_000 { return None; }
    let bytes = serde_json::to_vec(&json!({
        "phase":phase, "source":source, "values":values, "handles":handles
    })).ok()?;
    (bytes.len() <= LIMIT).then_some(bytes)
}

fn reply_bytes(reply: &Value) -> Option<Vec<u8>> {
    let bytes = serde_json::to_vec(reply).ok()?;
    if bytes.len() <= LIMIT {
        return Some(bytes);
    }
    // Never represent an already executed operation as a rejection.
    let notice = "The service reply exceeds the runner message size";
    let envelope = if reply["status"] == "completed" {
        json!({"status":"completed","output":{"completed":true,"output_unavailable":notice}})
    } else {
        json!({"status":"rejected","error":notice})
    };
    serde_json::to_vec(&envelope).ok()
}

fn parameter(name: &str) -> bool {
    name.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        && !matches!(name, "dataset" | "input_files" | "output_files" | "call_service"
            | "False" | "None" | "True" | "and" | "as" | "assert" | "async" | "await"
            | "break" | "class" | "continue" | "def" | "del" | "elif" | "else" | "except"
            | "finally" | "for" | "from" | "global" | "if" | "import" | "in" | "is"
            | "lambda" | "nonlocal" | "not" | "or" | "pass" | "raise" | "return"
            | "try" | "while" | "with" | "yield")
}

#[cfg(test)]
#[path = "tests/mod.rs"]
mod tests;
