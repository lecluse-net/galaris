//! The server transports a frozen activity. Only the dedicated sandbox
//! interprets its source. Its response is untrusted, including diagnostics.
use super::execution_plan::Plan;
use reqwest::{Client, Method};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::time::Duration;
use url::Url;
use uuid::Uuid;

const LIMIT: usize = 2_000_000;

pub(super) struct Runner {
    origin: Url,
    token: String,
}

pub(super) enum Observation {
    Running,
    Stopped(Option<Value>),
    Unavailable,
    Invalid,
}

impl Runner {
    pub(super) fn configured() -> Option<Self> {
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

    pub(super) fn identity(&self) -> String {
        hex::encode(Sha256::digest(self.origin.as_str()))
    }

    pub(super) async fn request(&self, id: Uuid, method: Method, payload: Option<Vec<u8>>) -> Observation {
        // This is a private, operator-provisioned origin. No URL, credential,
        // proxy or redirect can be selected by a Process or a returned frame.
        let mut url = self.origin.clone();
        url.set_path(&format!("/v1/invocations/{id}"));
        crate::core::tls::install_default();
        let Ok(client) = Client::builder()
            .https_only(true).no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .timeout(Duration::from_secs(4))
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
            429 | 502..=504 => return Observation::Unavailable,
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
    if frame["invocation_id"] != json!(id) || !frame["capability_call"].is_null() {
        return Observation::Invalid;
    }
    match (frame["status"].as_str(), frame["stopped"].as_bool()) {
        (Some("running"), Some(false)) => Observation::Running,
        (Some("success"), Some(true)) => Observation::Stopped(Some(frame["result"].take())),
        (Some("cancelled" | "error"), Some(true)) => Observation::Stopped(None),
        _ => Observation::Invalid,
    }
}

pub(super) fn payload(plan: &Plan, key: &str, data: &Value) -> Option<Vec<u8>> {
    let (code, dataset, phase) = plan.python_program(key)?;
    let inputs = plan.python_inputs(key, data)?;
    let (source, values) = if dataset {
        let dataset: Map<String, Value> = inputs.into_iter()
            .map(|(name, value)| Some((name, super::execution_plan::data::plain(&value)?)))
            .collect::<Option<_>>()?;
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
            values["input_files"] = json!([]);
            values["output_files"] = json!([]);
        }
        (source, values)
    } else {
        (code.to_owned(), json!({"input":inputs,"input_files":[],"output":{},"output_files":[]}))
    };
    if source.chars().count() > 200_000 { return None; }
    let bytes = serde_json::to_vec(&json!({
        "phase":phase, "source":source, "values":values, "handles":{}
    })).ok()?;
    (bytes.len() <= LIMIT).then_some(bytes)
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
mod tests {
    use super::*;

    #[test]
    fn runner_requires_dedicated_tls_credentials_and_receipts_bound_to_the_invocation() {
        let token = "x".repeat(32);
        for bad in ["http://runner", "https://user@runner", "https://runner/path",
            "https://runner?query", "https://runner#fragment", "https://runner:0"] {
            assert!(Runner::new(bad, token.clone()).is_none());
        }
        assert!(Runner::new("https://runner", " ".repeat(32)).is_none());
        assert!(Runner::new("https://runner:8443/", token).is_some());
        let id = Uuid::new_v4();
        let mut receipt = json!({"invocation_id":id,"status":"success","stopped":true,"result":{"output":{}}});
        let read = |key| observation(key, receipt.to_string().as_bytes());
        assert!(matches!(read(id), Observation::Stopped(Some(_))));
        assert!(matches!(read(Uuid::new_v4()), Observation::Invalid));
        receipt["stopped"] = json!(false);
        assert!(matches!(observation(id, receipt.to_string().as_bytes()), Observation::Invalid));
    }
}
