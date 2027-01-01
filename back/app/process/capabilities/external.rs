//! External workflow contracts. Credentials and transport state stay with the responder.
use super::{Reply, Request, Value};
use chrono::{DateTime, Utc};
use crate::core::crypto::Encryption;
use serde::Serialize;
use serde_json::Map;
use std::{collections::BTreeMap, time::Duration};
use uuid::Uuid;

pub const SERVICE_CODE: &str = "n8n";
pub const CANCEL_MODE: &str = "best_effort";

pub struct RunReference<'a> {
    pub id: Uuid,
    pub engine_run_id: Option<&'a str>,
    pub correlation_id: &'a str,
    pub callback_token: &'a str,
}

/// This transport projection intentionally has no local URI, task identity,
/// runtime or launch checkpoint. Process owns the authorized file references.
#[derive(Serialize)]
pub struct WebhookFile<'a> {
    pub id: &'a str,
    pub filename: &'a str,
    pub content_type: &'a str,
    pub size: Option<u64>,
    pub description: &'a str,
    pub slot: Option<&'a str>,
    pub download_url: &'a str,
    pub expires_at: DateTime<Utc>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct WorkflowDefinition {
    pub engine_process_id: String,
    pub label: String,
    pub active: bool,
}

#[derive(Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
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

pub struct ExecutionError {
    pub code: String,
    pub message: String,
    pub node_name: Option<String>,
}

pub struct StartReceipt {
    pub engine_run_id: String,
    /// Process owns diagnostic settings and field redaction before storage.
    pub raw: Value,
}

impl std::fmt::Debug for StartReceipt {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("StartReceipt")
            .finish_non_exhaustive()
    }
}

#[derive(Default)]
pub struct Snapshot {
    pub status: RunStatus,
    pub engine_run_id: Option<String>,
    // Business output only. Process must sanitize and bound it before storage.
    pub output: Option<Map<String, Value>>,
    pub error: Option<ExecutionError>,
    // Diagnostic data only. Process redacts fields and bounds this before storage.
    pub raw: Map<String, Value>,
}


pub struct Failure {
    pub code: &'static str,
    pub retryable: bool,
    pub webhook_attempted: bool,
}

impl From<crate::core::events::Unhandled> for Failure {
    fn from(_: crate::core::events::Unhandled) -> Self {
        Self { code: "invalid_configuration", retryable: false, webhook_attempted: false }
    }
}

pub struct Keys {
    pub api: &'static [&'static str],
    pub launch: &'static [&'static str],
}
pub static SETTINGS: Request<fn(()) -> Reply<'static, Keys>> =
    Request::new("process.external_settings_requested");

pub async fn keys() -> Result<Keys, sqlx::Error> {
    SETTINGS.emit(()).await.map_err(super::unavailable)
}

type Settings = BTreeMap<String, Option<String>>;
type Response<'a, T> = Reply<'a, Result<T, Failure>>;
type Handler<H> = Request<Box<H>>;
type Observe = Handler<dyn for<'a> Fn(&'a RunReference<'a>) -> Response<'a, Snapshot> + Send + Sync>;

pub struct Engine {
    pub timeout: Duration,
    pub health: Handler<dyn Fn(()) -> Response<'static, usize> + Send + Sync>,
    pub discover: Handler<dyn Fn(()) -> Response<'static, Vec<WorkflowDefinition>> + Send + Sync>,
    pub status: Handler<dyn for<'a> Fn((&'a str, &'a str)) -> Response<'a, RunStatus> + Send + Sync>,
    pub read: Observe,
    pub cancel: Observe,
}

impl Engine {
    pub fn new(timeout: Duration) -> Self {
        Self {
            timeout,
            health: Request::new("process.external_health_requested"),
            discover: Request::new("process.external_discovery_requested"),
            status: Request::new("process.external_status_requested"),
            read: Request::new("process.external_result_requested"),
            cancel: Request::new("process.external_cancel_requested"),
        }
    }

    pub async fn get_run(&self, run: &RunReference<'_>) -> Result<Snapshot, Failure> {
        self.read.emit(run).await?
    }

    pub async fn cancel_run(&self, run: &RunReference<'_>) -> Result<Snapshot, Failure> {
        self.cancel.emit(run).await?
    }

    pub async fn correlated_status(&self, workflow: &str, id: &str) -> Result<RunStatus, Failure> {
        self.status.emit((workflow, id)).await?
    }
}

pub static OPEN: Request<
    for<'a> fn((&'a Encryption, &'a Settings)) -> Reply<'a, Option<Engine>>,
> = Request::new("process.external_session_requested");

pub async fn open(key: Option<&Encryption>, values: &Settings) -> Option<Engine> {
    OPEN.emit((key?, values)).await.ok().flatten()
}

/// One-shot continuation, consumed only after authorizing delivery.
pub type Deliver = Box<dyn for<'a> FnOnce(Map<String, Value>, &'a [WebhookFile<'a>])
    -> Response<'a, StartReceipt> + Send>;
pub struct Launch<'a> {
    pub encryption: Option<&'a Encryption>,
    pub settings: &'a Settings,
    pub host: &'a str,
    pub workflow: &'a str,
    pub run: RunReference<'a>,
}
pub static START: Request<for<'a> fn(Launch<'a>) -> Response<'a, Deliver>> =
    Request::new("process.external_start_requested");
