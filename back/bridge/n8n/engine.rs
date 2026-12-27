use std::time::Duration;

use chrono::{DateTime, Utc};
use reqwest::{
    Url,
    header::{HeaderMap, HeaderName, HeaderValue},
};
use serde::Serialize;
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

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct WorkflowDefinition {
    pub(crate) engine_process_id: String,
    pub(crate) label: String,
    pub(crate) active: bool,
}

impl WorkflowDefinition {
    fn from_wire(mut row: Map<String, Value>) -> Option<Self> {
        let engine_process_id = identifier(row.get("id")?)?;
        let label = match row.remove("name") {
            Some(Value::String(name)) if !name.trim().is_empty() => name,
            _ => engine_process_id.clone(),
        };
        // n8n instances and their proxies may serialize activation as a
        // string or number. Never infer activation from a nonempty string.
        let active = match row.get("active") {
            Some(Value::Bool(active)) => *active,
            Some(Value::Number(value)) => value.as_f64() == Some(1.0),
            Some(Value::String(value)) => matches!(
                value.trim().to_ascii_lowercase().as_str(),
                "true" | "1" | "on" | "yes" | "t" | "y"
            ),
            _ => false,
        };
        Some(Self {
            engine_process_id,
            label,
            active,
        })
    }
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
    /// Process owns diagnostic settings and field redaction before storage.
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
                if let Some(definition) = WorkflowDefinition::from_wire(row) {
                    definitions.push(definition);
                } else {
                    tracing::warn!("Skipped n8n workflow without a usable identity");
                }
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
        if workflow.get("id").and_then(identifier).as_deref() != Some(workflow_id) {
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
            .find_map(|key| response.get(key).and_then(identifier))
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
        if response.get("id").and_then(identifier).as_deref() != Some(id)
            || response.get("workflowId").and_then(identifier).as_deref() != Some(workflow)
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
        if response.get("id").and_then(identifier).as_deref() != Some(id) {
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
                .map(Self::execution_error)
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
            .is_some_and(|returned| identifier(returned).as_deref() != Some(id))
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
        // n8n identifies a webhook by both method and path. POST to the
        // same path as a GET-only node could trigger a different workflow.
        let post = |method: &str| method.trim().eq_ignore_ascii_case("POST");
        let accepts_post = match options.get("httpMethod") {
            Some(Value::String(method)) => post(method),
            Some(Value::Array(methods)) => methods.iter().filter_map(Value::as_str).any(post),
            _ => true,
        };
        if !accepts_post {
            return Err(missing);
        }
        let path = options.get("path").and_then(identifier).ok_or(missing)?;
        let path = path.trim_matches('/');
        if path.is_empty() {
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

    // The complete response has already been redacted by mask_echoes.
    fn execution_error(raw: &Map<String, Value>) -> ExecutionError {
        ExecutionError {
            code: raw
                .get("name")
                .and_then(Value::as_str)
                .filter(|text| !text.is_empty())
                .unwrap_or("n8n_execution_error")
                .to_owned(),
            message: raw
                .get("message")
                .and_then(Value::as_str)
                .filter(|text| !text.is_empty())
                .unwrap_or("n8n execution error")
                .to_owned(),
            node_name: raw
                .get("node")
                .and_then(|node| node.get("name"))
                .and_then(Value::as_str)
                .filter(|text| !text.is_empty())
                .map(str::to_owned),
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

fn identifier(value: &Value) -> Option<String> {
    match value {
        Value::String(id) if !id.trim().is_empty() && !id.contains('\0') => {
            Some(id.trim().to_owned())
        }
        Value::Number(number) => Some(number.to_string()),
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
