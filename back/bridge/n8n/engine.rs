use std::time::Duration;

use chrono::{DateTime, Utc};
use reqwest::{
    Url,
    header::{HeaderMap, HeaderName, HeaderValue},
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use tokio::time::{Instant, timeout_at};
use uuid::Uuid;

use super::client::{Error, N8nClient, append_path, base_url, secret_header};

const RUN_ID: HeaderName = HeaderName::from_static("x-galaris-run-id");
const CALLBACK_URL: HeaderName = HeaderName::from_static("x-galaris-callback-url");
const IDEMPOTENCY: HeaderName = HeaderName::from_static("idempotency-key");

pub(crate) const SERVICE_CODE: &str = "n8n";
pub(crate) const CANCEL_MODE: &str = "best_effort";

/// Server-side configuration; never return it as an HTTP DTO or log it.
pub(crate) struct Configuration {
    pub(crate) api_base: String,
    pub(crate) api_key: String,
    pub(crate) webhook_base: String,
    pub(crate) webhook_auth_header: String,
    pub(crate) webhook_auth_token: String,
    pub(crate) callback_base: String,
    pub(crate) callback_auth_header: String,
    pub(crate) timeout: Duration,
}

pub(crate) struct RunReference<'a> {
    pub(crate) id: Uuid,
    pub(crate) engine_run_id: Option<&'a str>,
    pub(crate) correlation_id: &'a str,
    pub(crate) callback_token: &'a str,
}

/// This transport projection intentionally has no local URI, task identity,
/// runtime or launch checkpoint. Process owns the authorized file references.
#[derive(Serialize)]
pub(crate) struct WebhookFile<'a> {
    pub(crate) id: &'a str,
    pub(crate) filename: &'a str,
    pub(crate) content_type: &'a str,
    pub(crate) size: Option<u64>,
    pub(crate) description: &'a str,
    pub(crate) slot: Option<&'a str>,
    pub(crate) download_url: &'a str,
    pub(crate) expires_at: DateTime<Utc>,
}

#[derive(Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct WorkflowDefinition {
    #[serde(rename(deserialize = "id"))]
    pub(crate) engine_process_id: String,
    #[serde(rename(deserialize = "name"))]
    pub(crate) label: String,
    #[serde(default)]
    pub(crate) active: bool,
}

#[derive(Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum RunStatus {
    Queued,
    Running,
    Waiting,
    Success,
    Error,
    Cancelling,
    Cancelled,
    #[default]
    Unknown,
}

impl RunStatus {
    fn from_wire(status: Option<&Value>) -> Self {
        match status
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase()
            .replace('_', "-")
            .as_str()
        {
            "new" | "queued" => Self::Queued,
            "running" | "active" => Self::Running,
            "waiting" | "wait" | "waiting-for-webhook" => Self::Waiting,
            "success" | "succeeded" | "completed" => Self::Success,
            "error" | "failed" | "crashed" => Self::Error,
            "cancelling" | "canceling" | "stopping" => Self::Cancelling,
            "canceled" | "cancelled" | "stopped" => Self::Cancelled,
            _ => Self::Unknown,
        }
    }
}

pub(crate) struct ExecutionError {
    pub(crate) code: String,
    pub(crate) message: String,
    pub(crate) node_name: Option<String>,
}

pub(crate) struct StartReceipt {
    pub(crate) engine_run_id: String,
    /// Caller must apply Process diagnostic limits and field redaction before storage.
    pub(crate) raw: Value,
}

/// One-shot transport state. Dropping it after a failed Process recheck
/// never delivers a webhook. Do not log headers or callback credentials.
pub(crate) struct PreparedStart {
    deadline: Instant,
    webhook: Url,
    headers: HeaderMap,
    callback_token: String,
}

impl std::fmt::Debug for StartReceipt {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("StartReceipt")
            .finish_non_exhaustive()
    }
}

#[derive(Default)]
pub(crate) struct Snapshot {
    pub(crate) status: RunStatus,
    pub(crate) engine_run_id: Option<String>,
    // Business output only. Process must sanitize and bound it before storage.
    pub(crate) output: Option<Map<String, Value>>,
    pub(crate) error: Option<ExecutionError>,
    // Diagnostic data only. Process redacts fields and bounds this before storage.
    pub(crate) raw: Map<String, Value>,
}

pub(crate) struct Engine {
    configuration: Configuration,
    client: N8nClient,
    api_base: Url,
}

impl Engine {
    pub(crate) fn timeout(&self) -> Duration {
        self.configuration.timeout
    }

    pub(crate) fn new(configuration: Configuration) -> Result<Self, Error> {
        if configuration.api_base.trim().is_empty() {
            return Err(Error::new("missing_url", false));
        }
        if configuration.api_key.is_empty() {
            return Err(Error::new("missing_api_key", false));
        }
        let api_base = base_url(&configuration.api_base, "invalid_api_url")?;
        let client = N8nClient::new(&api_base, &configuration.api_key, configuration.timeout)?;
        Ok(Self {
            configuration,
            client,
            api_base,
        })
    }

    /// Connection diagnostic: API access only, never inspect or call a webhook.
    pub(crate) async fn health(&self) -> Result<usize, Error> {
        self.client.visit_workflows(None, |_| Ok(())).await
    }

    pub(crate) async fn sync_definitions(&self) -> Result<Vec<WorkflowDefinition>, Error> {
        let mut definitions = Vec::new();
        self.client
            .visit_workflows(None, |row| {
                let definition: WorkflowDefinition = serde_json::from_value(Value::Object(row))
                    .map_err(|_| Error::new("invalid_response", false))?;
                if definition.engine_process_id.trim().is_empty()
                    || definition.label.trim().is_empty()
                {
                    return Err(Error::new("invalid_response", false));
                }
                definitions.push(definition);
                Ok(())
            })
            .await?;
        Ok(definitions)
    }

    #[cfg(test)]
    pub(crate) async fn start_run(
        &self,
        workflow_id: &str,
        run: &RunReference<'_>,
        input: Map<String, Value>,
        files: &[WebhookFile<'_>],
    ) -> Result<StartReceipt, Error> {
        let prepared = self.prepare_start(workflow_id, run).await?;
        self.deliver_start(prepared, input, files).await
    }

    pub(crate) async fn prepare_start(
        &self,
        workflow_id: &str,
        run: &RunReference<'_>,
    ) -> Result<PreparedStart, Error> {
        let deadline = Instant::now()
            .checked_add(self.timeout())
            .ok_or(Error::new("invalid_configuration", false))?;
        let headers = self.launch_headers(run)?;
        let mut workflow = timeout_at(deadline, self.client.get_workflow(workflow_id))
            .await
            .map_err(|_| Error::new("engine_timeout", true))??;
        if workflow.get("id").and_then(Value::as_str) != Some(workflow_id)
            || workflow.get("name").and_then(Value::as_str).is_none()
        {
            return Err(Error::new("invalid_response", false));
        }
        let webhook = self.webhook_target(workflow.remove("nodes"))?;
        Ok(PreparedStart {
            deadline,
            webhook,
            headers,
            callback_token: run.callback_token.to_owned(),
        })
    }

    pub(crate) async fn deliver_start(
        &self,
        prepared: PreparedStart,
        mut input: Map<String, Value>,
        files: &[WebhookFile<'_>],
    ) -> Result<StartReceipt, Error> {
        let PreparedStart {
            deadline,
            webhook,
            headers,
            callback_token,
        } = prepared;
        if !files.is_empty() {
            let files = files
                .iter()
                .map(|file| {
                    let mut value = serde_json::to_value(file)?;
                    value["kind"] = Value::String("galaris_file_ref".into());
                    Ok::<_, serde_json::Error>(value)
                })
                .collect::<Result<Vec<_>, _>>()
                .map_err(|_| Error::new("invalid_request", false))?;
            input.insert("files".into(), Value::Array(files));
        }
        // Discovery and delivery share the Process start budget. Never start
        // a webhook after that budget has already been consumed.
        if Instant::now() >= deadline {
            return Err(Error::new("engine_timeout", true));
        }
        let mut response = timeout_at(deadline, self.client.call_webhook(webhook, &input, headers))
            .await
            .map_err(|_| Error::new("engine_timeout", true).after_webhook())?
            .map_err(Error::after_webhook)?;
        let engine_run_id = ["executionId", "execution_id", "id"]
            .into_iter()
            .find_map(|key| response.get(key).and_then(execution_id))
            .ok_or(Error::new("missing_execution_id", false).after_webhook())?;
        if engine_run_id.chars().count() > 255
            || matches!(engine_run_id.as_str(), "." | "..")
            || [
                self.configuration.api_key.as_str(),
                self.configuration.webhook_auth_token.as_str(),
                callback_token.as_str(),
            ]
            .into_iter()
            .any(|secret| !secret.is_empty() && engine_run_id.contains(secret))
        {
            return Err(Error::new("invalid_execution_id", false).after_webhook());
        }
        self.mask_echoes(&mut response, &callback_token);
        Ok(StartReceipt {
            engine_run_id,
            raw: Value::Object(response),
        })
    }

    /// Only the execution identity and status belong in a first inbound
    /// correlation. Read neither outputs nor workflow credentials into Work.
    pub(crate) async fn correlated_status(
        &self,
        workflow: &str,
        id: &str,
    ) -> Result<RunStatus, Error> {
        let response = self.client.get_execution(id, false).await?;
        if response.get("id").and_then(execution_id).as_deref() != Some(id)
            || response.get("workflowId").and_then(execution_id).as_deref() != Some(workflow)
        {
            return Err(Error::new("invalid_response", false));
        }
        Ok(RunStatus::from_wire(response.get("status")))
    }

    pub(crate) async fn get_run(&self, run: &RunReference<'_>) -> Result<Snapshot, Error> {
        let Some(id) = run.engine_run_id.filter(|id| !id.is_empty()) else {
            return Ok(Snapshot::default());
        };
        let mut response = self.client.get_execution(id, true).await?;
        if response.get("id").and_then(execution_id).as_deref() != Some(id) {
            return Err(Error::new("invalid_response", false));
        }
        let status = RunStatus::from_wire(response.get("status"));
        self.mask_echoes(&mut response, run.callback_token);
        let result = response.get("data").and_then(|data| data.get("resultData"));
        let output = if status == RunStatus::Success {
            result.and_then(execution_output).cloned()
        } else {
            None
        };
        let error = if status == RunStatus::Error {
            result
                .and_then(|result| result.get("error"))
                .and_then(Value::as_object)
                .map(|error| self.execution_error(error, run.callback_token))
        } else {
            None
        };
        Ok(Snapshot {
            status,
            engine_run_id: Some(id.into()),
            output,
            error,
            raw: response,
        })
    }

    pub(crate) async fn cancel_run(&self, run: &RunReference<'_>) -> Result<Snapshot, Error> {
        let id = run
            .engine_run_id
            .filter(|id| !id.is_empty())
            .ok_or(Error::new("cancel_unsupported", false))?;
        let mut response = self.client.stop_execution(id).await?;
        if response
            .get("id")
            .is_some_and(|returned| execution_id(returned).as_deref() != Some(id))
        {
            return Err(Error::new("invalid_response", false));
        }
        let status = RunStatus::from_wire(response.get("status"));
        // A successful POST is acknowledgement of the stop request, not proof
        // the run stopped. Only a terminal status establishes a terminal event.
        let status = match status {
            RunStatus::Success | RunStatus::Error | RunStatus::Cancelled => status,
            _ => RunStatus::Cancelling,
        };
        self.mask_echoes(&mut response, run.callback_token);
        Ok(Snapshot {
            status,
            engine_run_id: Some(id.into()),
            raw: response,
            ..Snapshot::default()
        })
    }

    // An execution can echo transport secrets inside arbitrary diagnostic strings.
    fn mask_echoes(&self, response: &mut Map<String, Value>, callback: &str) {
        let secrets = [
            self.configuration.api_key.as_str(),
            self.configuration.webhook_auth_token.as_str(),
            callback,
        ];
        fn mask(value: &mut Value, secrets: &[&str]) {
            match value {
                Value::String(text) => {
                    for &secret in secrets {
                        if !secret.is_empty() && text.contains(secret) {
                            *text = text.replace(secret, "***");
                        }
                    }
                }
                Value::Array(items) => items.iter_mut().for_each(|item| mask(item, secrets)),
                Value::Object(map) => map.values_mut().for_each(|item| mask(item, secrets)),
                _ => {}
            }
        }
        response
            .values_mut()
            .for_each(|value| mask(value, &secrets));
    }

    fn launch_headers(&self, run: &RunReference<'_>) -> Result<HeaderMap, Error> {
        let mut headers = HeaderMap::new();
        if run.correlation_id.trim().is_empty() {
            return Err(Error::new("invalid_correlation_id", false));
        }
        headers.insert(
            IDEMPOTENCY,
            secret_header(run.correlation_id, "invalid_correlation_id")?,
        );
        if !self.configuration.webhook_auth_token.is_empty() {
            let name = auth_header(&self.configuration.webhook_auth_header)?;
            headers.insert(
                name,
                secret_header(
                    &self.configuration.webhook_auth_token,
                    "invalid_webhook_auth",
                )?,
            );
        }
        if !run.callback_token.is_empty() {
            let name = auth_header(&self.configuration.callback_auth_header)?;
            if headers.contains_key(&name) {
                return Err(Error::new("invalid_auth_header", false));
            }
            headers.insert(
                name,
                secret_header(run.callback_token, "invalid_callback_token")?,
            );
        }
        if !self.configuration.callback_base.trim().is_empty() {
            let callback = base_url(&self.configuration.callback_base, "invalid_callback_url")?;
            let url = append_path(
                &callback,
                &["api", "processes", "runs", &run.id.to_string(), "events"],
                "invalid_callback_url",
            )?;
            headers.insert(
                CALLBACK_URL,
                HeaderValue::from_str(url.as_str())
                    .map_err(|_| Error::new("invalid_callback_url", false))?,
            );
            headers.insert(
                RUN_ID,
                HeaderValue::from_str(&run.id.to_string())
                    .map_err(|_| Error::new("invalid_callback_url", false))?,
            );
        }
        Ok(headers)
    }

    fn webhook_target(&self, nodes: Option<Value>) -> Result<Url, Error> {
        let missing = Error::new("invalid_webhook_url", false);
        let nodes = match nodes {
            Some(Value::Array(nodes)) => nodes,
            _ => return Err(missing),
        };
        let webhook = nodes
            .into_iter()
            .find(|node| {
                node.get("type")
                    .and_then(Value::as_str)
                    .is_some_and(|kind| kind.ends_with(".webhook"))
            })
            .ok_or(missing)?;
        let options = webhook
            .get("parameters")
            .and_then(Value::as_object)
            .ok_or(missing)?;
        if let Some(method) = options.get("httpMethod").and_then(Value::as_str)
            && !method.eq_ignore_ascii_case("POST")
        {
            return Err(missing);
        }
        let path = options
            .get("path")
            .and_then(Value::as_str)
            .ok_or(missing)?
            .trim()
            .trim_matches('/');
        if path.is_empty() || path.contains(['?', '#', '\\', '%']) {
            return Err(missing);
        }
        let mut parts = vec!["webhook"];
        parts.extend(path.split('/'));
        let custom = if self.configuration.webhook_base.trim().is_empty() {
            None
        } else {
            Some(base_url(
                &self.configuration.webhook_base,
                "invalid_webhook_url",
            )?)
        };
        append_path(
            custom.as_ref().unwrap_or(&self.api_base),
            &parts,
            "invalid_webhook_url",
        )
    }

    fn execution_error(&self, raw: &Map<String, Value>, callback_token: &str) -> ExecutionError {
        let clean = |value: &str, max_chars| {
            let mut value = value.to_owned();
            for secret in [
                &*self.configuration.api_key,
                &*self.configuration.webhook_auth_token,
                callback_token,
            ] {
                if !secret.is_empty() {
                    value = value.replace(secret, "***");
                }
            }
            value.chars().take(max_chars).collect::<String>()
        };
        ExecutionError {
            code: clean(
                raw.get("name")
                    .and_then(Value::as_str)
                    .filter(|text| !text.is_empty())
                    .unwrap_or("n8n_execution_error"),
                120,
            ),
            message: clean(
                raw.get("message")
                    .and_then(Value::as_str)
                    .filter(|text| !text.is_empty())
                    .unwrap_or("n8n execution error"),
                2_000,
            ),
            node_name: raw
                .get("node")
                .and_then(|node| node.get("name"))
                .and_then(Value::as_str)
                .filter(|text| !text.is_empty())
                .map(|text| clean(text, 255)),
        }
    }
}

fn auth_header(value: &str) -> Result<HeaderName, Error> {
    let header = HeaderName::from_bytes(value.trim().as_bytes())
        .map_err(|_| Error::new("invalid_auth_header", false))?;
    if matches!(
        header.as_str(),
        "host"
            | "content-type"
            | "content-length"
            | "transfer-encoding"
            | "proxy-authorization"
            | "connection"
            | "upgrade"
            | "x-n8n-api-key"
            | "idempotency-key"
            | "x-galaris-run-id"
            | "x-galaris-callback-url"
    ) {
        return Err(Error::new("invalid_auth_header", false));
    }
    Ok(header)
}

fn execution_id(value: &Value) -> Option<String> {
    match value {
        Value::String(id) if !id.trim().is_empty() && !id.chars().any(char::is_control) => {
            Some(id.trim().to_owned())
        }
        Value::Number(number) if number.is_i64() || number.is_u64() => Some(number.to_string()),
        _ => None,
    }
}

fn execution_output(result: &Value) -> Option<&Map<String, Value>> {
    let last_node = result.get("lastNodeExecuted")?.as_str()?;
    result
        .get("runData")?
        .get(last_node)?
        .as_array()?
        .last()?
        .get("data")?
        .get("main")?
        .as_array()?
        .iter()
        .filter_map(Value::as_array)
        .flatten()
        .find_map(|item| item.get("json").and_then(Value::as_object))
}
