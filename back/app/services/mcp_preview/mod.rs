//! Non-persistent administrator diagnostics and human-prepared candidates.
use super::{definition_update, external_mcp::preview, management_read};
use crate::core::{
    authorize,
    http::{ApiError, AppState, localized},
    params::crypto::Encryption,
    user::Actor,
};
use axum::{
    Json, Router,
    extract::State,
    http::{HeaderMap, StatusCode},
    routing::post,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::LazyLock,
    time::{Duration, Instant},
};
use tokio::time::timeout;

pub(super) mod candidates;
mod network;
#[cfg(test)]
mod tests;

type Params = BTreeMap<String, Option<String>>;
const EDIT: &[&str] = &["SERVICE_EDIT"];
static SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/services/mcp-candidates", post(candidates::prepare))
        .route("/api/services/test-mcp", post(test))
}

fn text(headers: &HeaderMap, key: &str) -> String {
    static MESSAGES: LazyLock<BTreeMap<String, [String; 3]>> = LazyLock::new(|| {
        serde_json::from_str(include_str!("messages.json")).expect("MCP messages")
    });
    let translations = &MESSAGES[key];
    localized(headers, translations.each_ref().map(String::as_str)).into()
}

fn not_found(headers: &HeaderMap, id: i32) -> String {
    text(headers, "tool_not_found").replace("${service_id}", &id.to_string())
}
fn denied() -> ApiError {
    ApiError::new(StatusCode::FORBIDDEN, "Forbidden")
}
fn invalid(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        text(headers, "invalid_tool_definition"),
    )
}

#[derive(Deserialize)]
pub(super) struct Input {
    pub service_id: Option<i32>,
    pub code: String,
    pub mcp_config: Value,
    #[serde(default)]
    pub params: Params,
}

async fn test(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Json(input): Json<Input>,
) -> Result<Json<Value>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, EDIT).await?;
    if !input.mcp_config.is_object()
        || definition_update::normalize(json!({"mcp_config":input.mcp_config})).is_err()
    {
        return Err(invalid(&headers));
    }
    let previous = if let Some(id) = input.service_id {
        let record: Option<(String, bool, Option<Value>)> =
            sqlx::query_as("SELECT code,can_disable,mcp_config FROM services WHERE id=$1")
                .bind(id)
                .fetch_optional(&state.pool)
                .await?;
        let Some((code, can_disable, saved)) = record else {
            return Ok(Json(
                json!({"success":false,"message":not_found(&headers,id),"tested_at":null,"duration_ms":0,"truncated":false,"failure_kind":null,"diagnostics":[],"tools":[]}),
            ));
        };
        if !management_read::can_edit_service(&code, can_disable) {
            return Err(denied());
        }
        saved.unwrap_or(Value::Null)
    } else {
        if !management_read::can_edit_service(&input.code, true) {
            return Err(denied());
        }
        Value::Null
    };
    let value = if input.mcp_config["type"] == "stdio" {
        stdio_report(&headers, &input, &previous, state.encryption.as_deref())
    } else {
        let key = state.encryption.as_deref().ok_or_else(ApiError::internal)?;
        diagnose(&state.pool, key, &headers, &input, &previous).await
    };
    authorize::require_any(&state.pool, &actor, &headers, EDIT).await?;
    Ok(Json(value))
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

fn stdio_report(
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

pub(super) async fn diagnose(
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
    let result = timeout(Duration::from_secs(30), async {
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
        let address = network::probe(&target.url, &mut report).await;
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
    })
    .await
    .unwrap_or(Err("timeout"));
    report.finish(result)
}
