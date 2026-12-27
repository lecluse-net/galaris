//! The server transports a frozen activity. Only the dedicated sandbox
//! interprets its source. Its response is untrusted, including diagnostics.
use super::execution_plan::Plan;
use reqwest::{Client, Method};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use url::Url;
use uuid::Uuid;

const LIMIT: usize = 2_000_000;

pub(super) struct Runner {
    origin: Url,
    token: String,
}

pub(super) enum Observation {
    Running,
    Capacity,
    Unknown,
    Call(Value),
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

    pub(super) async fn request(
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

/// Expose run-local URIs in place of the private provider identifiers.
/// A variable and the launch manifest may point to the same attachment.
pub(super) fn input_files(
    snapshot: &Value,
    native: &Value,
    inputs: &Map<String, Value>,
) -> Vec<Value> {
    let mut list = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    let mut add = |uri: &str, description: &str| {
        if seen.insert(uri.to_owned()) {
            list.push(json!({"uri":uri,"description":description}));
        }
    };
    if snapshot["native_import"] == true {
        for item in snapshot["files"].as_array().into_iter().flatten() {
            if let Some(uri) = item["attachment_uri"].as_str() {
                add(uri, item["description"].as_str().unwrap_or_default());
            }
        }
    }
    for item in native["workspace_files"].as_array().into_iter().flatten() {
        if let Some(uri) = item["uri"].as_str() {
            add(uri, item["description"].as_str().unwrap_or_default());
        }
    }
    for item in super::execution_plan::resource_list(inputs) {
        if let Some(uri) = item["uri"].as_str() {
            add(uri, "");
        }
    }
    list
}

pub(super) fn output_files(receipt: &Value) -> Option<Vec<Value>> {
    let Some(value) = receipt.get("output_files") else {
        return Some(Vec::new());
    };
    value
        .as_array()?
        .iter()
        .map(|item| {
            let uri = item["uri"].as_str()?;
            if uri.trim().is_empty()
                || uri.contains('\0')
                || item
                    .as_object()?
                    .keys()
                    .any(|key| !matches!(key.as_str(), "uri" | "description"))
            {
                return None;
            }
            let description = match item.get("description") {
                None | Some(Value::Null) => String::new(),
                Some(Value::String(s)) => s.clone(),
                Some(other) => other.to_string(),
            };
            if description.contains('\0') {
                return None;
            }
            Some(json!({"uri":uri,"description":description}))
        })
        .collect()
}

pub(super) fn handle(invocation: Uuid, alias: &str) -> Uuid {
    Uuid::new_v5(&invocation, alias.as_bytes())
}

fn handles(
    plan: &Plan,
    key: &str,
    invocation: Uuid,
) -> Option<std::collections::BTreeMap<String, Uuid>> {
    let operations = plan.python_capabilities(key)?;
    // process-runner/supervisor.py rejects any larger handles object.
    if operations.len() > 16 {
        return None;
    }
    Some(
        operations
            .keys()
            .map(|alias| (alias.to_string(), handle(invocation, alias)))
            .collect(),
    )
}

pub(super) fn payload(
    plan: &Plan,
    key: &str,
    data: &Value,
    files: &[Value],
    id: Uuid,
) -> Option<Vec<u8>> {
    let handles = handles(plan, key, id)?;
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
            values["input_files"] = json!(files);
            values["output_files"] = json!([]);
        }
        (source, values)
    } else {
        (
            code.to_owned(),
            json!({"input":inputs,"input_files":files,"output":{},"output_files":[]}),
        )
    };
    encode(phase, &source, &values, &json!(handles))
}

pub(super) fn encode(phase:&str,source:&str,values:&Value,handles:&Value)->Option<Vec<u8>> {
    if source.chars().count() > 200_000 { return None; }
    let bytes = serde_json::to_vec(&json!({
        "phase":phase, "source":source, "values":values, "handles":handles
    })).ok()?;
    (bytes.len() <= LIMIT).then_some(bytes)
}

pub(super) fn reply_bytes(reply: &Value) -> Option<Vec<u8>> {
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
mod tests {
    use super::*;

    #[test]
    fn activity_files_keep_local_identity_and_exclude_provider_uris() {
        let local = format!(
            "galaris://processes/runs/{}/attachments/{}",
            Uuid::new_v4(),
            Uuid::new_v4()
        );
        let next = format!("file://{}", Uuid::new_v4());
        let source = json!({"native_import":true,"files":[{"uri":"private://original","attachment_uri":local,"description":"Report"}]});
        let data =
            json!({"file":{"type":"File","value":local},"doc":{"type":"Document","value":next}});
        let list = input_files(&source, &json!({}), data.as_object().unwrap());
        assert_eq!(
            json!(list),
            json!([{"uri":local,"description":"Report"},{"uri":next,"description":""}])
        );
        assert_eq!(output_files(&json!({"output_files":list})).unwrap(), list);
        assert!(output_files(&json!({"output_files":[{"uri":next,"agent":4}]})).is_none());
        assert!(output_files(&json!({"output_files":[{"uri":null}]})).is_none());
    }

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
