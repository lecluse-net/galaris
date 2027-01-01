//! In-process diagnostics only. A single responder owns each probe and
//! returns its sanitized result without publishing credentials or saving tools.
use super::{Inventory, Kind, preview};
use crate::{
    app::services::mcp_preview::{Input, text},
    core::{crypto::Encryption, events::{Reply, Request}, http::{ApiError, AppState}},
};
use axum::http::HeaderMap;
use serde_json::{Value, json};
use std::time::Instant;

mod network;

static SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);

static SERVICE_TEST: Request<
    for<'a> fn((&'a AppState, &'a HeaderMap, &'a Input, &'a Value))
        -> Reply<'a, Result<Value, ApiError>>,
> = Request::new("service.mcp_test_requested");

type Rows = Vec<(Kind, String, String)>;

pub(crate) enum Check {
    Reachable,
    PublicTools,
}

static CONNECTION_TEST: Request<
    for<'a> fn((&'a sqlx::PgPool, &'a Inventory, Check)) -> Reply<'a, Option<Rows>>,
> = Request::new("connection.mcp_test_requested");

pub(crate) fn subscribe() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        SERVICE_TEST.subscribe(|(state, headers, input, previous)| Box::pin(async move {
            if input.mcp_config["type"] == "stdio" {
                return Ok(stdio_report(headers, input, previous, state.encryption.as_deref()));
            }
            let key = state.encryption.as_deref().ok_or_else(ApiError::internal)?;
            Ok(diagnose(&state.pool, key, headers, input, previous).await)
        })).expect("unique service MCP diagnostics responder");
        CONNECTION_TEST.subscribe(|(pool, target, check)| Box::pin(async move {
            match check {
                Check::Reachable => target.list(pool, false).await.map(|_| Vec::new()),
                Check::PublicTools => target.public_list(pool, false).await,
            }
        })).expect("unique connection MCP diagnostics responder");
    });
}

pub(in crate::app::services) async fn service(
    state: &AppState, headers: &HeaderMap, input: &Input, previous: &Value,
) -> Result<Value, ApiError> {
    #[cfg(test)]
    subscribe();
    SERVICE_TEST.emit((state, headers, input, previous)).await.map_err(|_| ApiError::internal())?
}

pub(crate) async fn connection(
    pool: &sqlx::PgPool, target: &Inventory, check: Check,
) -> Result<Option<Rows>, ApiError> {
    #[cfg(test)]
    subscribe();
    CONNECTION_TEST.emit((pool, target, check)).await.map_err(|_| ApiError::internal())
}

struct Report<'a> {
    headers: &'a HeaderMap,
    steps: Vec<Value>,
    started: Instant,
}

impl Report<'_> {
    fn step(
        &mut self,
        stage: &str,
        status: &str,
        key: &str,
        values: &[(&str, &str)],
        started: Option<Instant>,
    ) {
        let mut message = text(self.headers, key);
        for (name, value) in values {
            message = message.replace(&format!("${{{name}}}"), value);
        }
        self.steps.push(json!({"stage":stage,"status":status,"message":message,"duration_ms":started.map(|s|s.elapsed().as_millis() as u64)}));
    }
    fn finish(self, result: Result<(Vec<Value>, bool), &str>) -> Value {
        let failure = result.as_ref().err().copied();
        let (tools, truncated) = result.unwrap_or_default();
        let key = match failure {
            None => "tools_available".into(),
            Some("timeout") => "timeout".into(),
            Some(kind @ ("dns" | "tcp" | "tls")) => format!("{kind}_summary"),
            Some(kind) => format!("{kind}_failed"),
        };
        let message = text(self.headers, &key).replace("${count}", &tools.len().to_string());
        json!({"success":failure.is_none(),"message":message,"tested_at":chrono::Utc::now(),"duration_ms":self.started.elapsed().as_millis() as u64,
            "failure_kind":failure,"truncated":truncated,"tools":tools,"diagnostics":self.steps})
    }
}

pub(in crate::app::services) fn stdio_report(
    headers: &HeaderMap,
    input: &Input,
    previous: &Value,
    key: Option<&Encryption>,
) -> Value {
    let mut report = Report {
        headers,
        steps: Vec::new(),
        started: Instant::now(),
    };
    let config = &input.mcp_config;
    if preview::check_stdio(config, previous, &input.params, key).is_none() {
        report.step("configuration", "error", "configuration_failed", &[], None);
        return report.finish(Err("configuration"));
    }
    let auth = config["auth"]["type"].as_str().unwrap_or("none");
    report.step(
        "configuration",
        "success",
        "configuration_valid",
        &[("transport", "stdio"), ("auth_type", auth)],
        None,
    );
    report.step("dns", "skipped", "network_not_applicable_stdio", &[], None);
    // SERVICE_EDIT permits diagnosis, never executing a submitted command.
    report.step("process", "error", "process_failed", &[], None);
    report.finish(Err("process"))
}

pub(in crate::app::services) async fn diagnose(
    pool: &sqlx::PgPool,
    key: &Encryption,
    headers: &HeaderMap,
    input: &Input,
    previous: &Value,
) -> Value {
    let target = preview::prepare(&input.mcp_config, previous, &input.params, key);
    run(pool, headers, &input.mcp_config, target).await
}

pub(super) async fn run(
    pool: &sqlx::PgPool,
    headers: &HeaderMap,
    config: &Value,
    target: Option<preview::Target>,
) -> Value {
    let mut report = Report {
        headers,
        steps: Vec::new(),
        started: Instant::now(),
    };
    let result = async {
        let _slot = SLOTS.acquire().await.map_err(|_| "timeout")?;
        let Some(target) = target else {
            report.step("configuration", "error", "configuration_failed", &[], None);
            return Err("configuration");
        };
        let auth = config["auth"]["type"].as_str().unwrap_or("none");
        let transport = config["type"].as_str().unwrap_or_default();
        report.step(
            "configuration",
            "success",
            "configuration_valid",
            &[("transport", transport), ("auth_type", auth)],
            None,
        );
        let address = crate::core::settings::remote_control(
            30, network::probe(&target.url, &mut report),
        ).await.unwrap_or(Err("timeout"));
        let started = Instant::now();
        let (attempted, discovery) = match address {
            Ok(address) => (true, target.discover(pool, address).await),
            Err(kind) => (false, Err(kind)),
        };
        let (status, detail) = match &discovery {
            Err("authentication") => ("error", "auth_rejected"),
            Err("authorization") => ("error", "authorization_rejected"),
            _ if auth == "none" => ("skipped", "auth_not_configured"),
            Err(_) => ("warning", "auth_not_verified"),
            Ok(_) => ("success", "auth_accepted"),
        };
        report.step("authentication", status, detail, &[], None);
        match &discovery {
            Ok((tools, _)) => {
                report.step(
                    "protocol",
                    "success",
                    "protocol_success",
                    &[],
                    Some(started),
                );
                report.step(
                    "discovery",
                    "success",
                    "discovery_success",
                    &[("count", &tools.len().to_string())],
                    None,
                );
            }
            Err(_) if !attempted => {
                report.step("protocol", "skipped", "protocol_not_attempted", &[], None)
            }
            Err(kind) => {
                let key = match *kind {
                    "timeout" => "timeout".to_owned(),
                    "tcp" => "tcp_summary".into(),
                    kind => format!("{kind}_failed"),
                };
                report.step("protocol", "error", &key, &[], Some(started));
            }
        }
        discovery
    }
    .await;
    report.finish(result)
}
