//! Redacted details by exact Service code for the read-only administration tool.

use serde::Deserialize;
use serde_json::{Map, Value, json};
use sqlx::{Postgres, Row, Transaction};

use crate::{app::harness::contracts::InferenceError, core::params::crypto::Encryption};

use super::{
    management_read::{self, COLUMNS},
    native_capabilities::SERVICE_GET,
    service_catalogue::{Grant, Scope, authorize_scope},
};

pub(crate) const HUMAN_ONLY: &[&str] = &[
    "service", "agent", "process", "lab", "goal", "skills", "console",
];

pub(crate) struct Permit(pub(crate) Grant);

pub(crate) async fn authorize(
    tx: &mut Transaction<'_, Postgres>,
    agent_id: i32,
) -> Result<Permit, InferenceError> {
    authorize_scope(tx, agent_id, &SERVICE_GET)
        .await
        .map(Permit)
}

pub(crate) fn schema() -> Value {
    json!({
        "type":"object", "additionalProperties":false, "required":["service_code"],
        "properties":{"service_code":{"type":"string","minLength":1,"maxLength":100}},
    })
}

#[derive(Deserialize)]
struct Request {
    service_code: String,
}

pub(crate) enum ReadError {
    InvalidArguments,
    NotFound,
    Storage,
}

impl Permit {
    pub(crate) async fn authorize_observation(
        self, tx: &mut Transaction<'_, Postgres>, arguments: &Map<String, Value>,
    ) -> Result<(), InferenceError> {
        let code = arguments.get("service_code").and_then(Value::as_str).ok_or(InferenceError::Forbidden)?;
        management_read::lock_by_code(tx, code).await.map_err(|_| InferenceError::Storage)?
            .ok_or(InferenceError::Forbidden)?;
        Ok(())
    }

    pub(crate) async fn read(
        self,
        tx: &mut Transaction<'_, Postgres>,
        arguments: Map<String, Value>,
        encryption: &Encryption,
    ) -> Result<String, ReadError> {
        let request: Request = serde_json::from_value(Value::Object(arguments))
            .map_err(|_| ReadError::InvalidArguments)?;
        let code = request.service_code.as_str();
        if code.is_empty() || code.chars().count() > 100 || code.contains('\0') {
            return Err(ReadError::InvalidArguments);
        }
        let sql = format!(
            "WITH projection AS (SELECT {COLUMNS} FROM public.services WHERE code=$1) {}",
            include_str!("service_detail_snapshot.sql")
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(code)
            .fetch_optional(&mut **tx)
            .await
            .map_err(|_| ReadError::Storage)?
            .ok_or(ReadError::NotFound)?;
        let channels = management_read::configured_channels(tx)
            .await
            .map_err(|_| ReadError::Storage)?;
        let mut tool = management_read::project(&row, &channels)
            .map_err(|_| ReadError::Storage)?
            .public;
        let can_disable = tool["can_disable"] == true;
        let executable = tool["mcp_config"]["type"] == "stdio";
        redact_admin_detail(&mut tool, executable);
        let allowed_actions = if matches!(self.0.scope, Scope::All)
            && can_disable
            && !executable
            && !HUMAN_ONLY.contains(&code)
        {
            if management_read::can_edit_service(code, can_disable) {
                &(["settings", "definition"])[..]
            } else {
                &(["settings"])[..]
            }
        } else {
            &[]
        };
        let version_input: Vec<u8> = row
            .try_get("version_input")
            .map_err(|_| ReadError::Storage)?;
        // A latest-read stamp, not a durable receipt or a Python version token.
        // Only a writer implementing the same version contract may consume it.
        let version = hex::encode(
            encryption.authenticate(b"galaris-service-detail-read-v1\0", &version_input),
        );
        Ok(json!({"success":true,"service_code":code,"tool":tool,"version":version,"allowed_actions":allowed_actions}).to_string())
    }
}

fn redact_admin_detail(tool: &mut Value, executable: bool) {
    if executable {
        let command_configured = tool["mcp_config"]["command"]
            .as_str()
            .is_some_and(|command| !command.is_empty());
        tool["mcp_config"] = json!({"type":"stdio","command_configured":command_configured});
        if let Some(params) = tool["connection_schema"]["params"].as_object_mut() {
            for entry in params.values_mut() {
                entry["default"] = Value::Null;
            }
        }
        if let Some(params) = tool["global_params"].as_object_mut() {
            for entry in params.values_mut() {
                entry["value"] = Value::Null;
            }
        }
    }

    for (field, keys) in [
        ("mcp_config", &["url"][..]),
        ("rest_config", &["base_url"][..]),
        ("file_share_config", &["base_url"][..]),
        ("listener_config", &["url"][..]),
    ] {
        if let Some(config) = tool[field].as_object_mut() {
            for key in keys {
                sanitize_url(config.get_mut(*key));
            }
        }
    }
    for field in ["calendar_config", "carddav_config", "messenger_config"] {
        if let Some(config) = tool[field]
            .get_mut("settings")
            .and_then(Value::as_object_mut)
        {
            for key in [
                "url",
                "base_url",
                "homeserver",
                "issuer",
                "authorization_endpoint",
                "token_endpoint",
            ] {
                sanitize_url(config.get_mut(key));
            }
        }
    }
}

/// Saved locators may predate credential-free URL validation. Never echo an
/// unparseable value, user information, the query or the fragment.
fn sanitize_url(value: Option<&mut Value>) {
    let Some(value) = value else { return };
    let Some(raw) = value.as_str() else { return };
    if raw.is_empty() || raw == "********" {
        return;
    }
    let clean = url::Url::parse(raw)
        .ok()
        .filter(|url| url.has_host())
        .and_then(|mut url| {
            url.set_password(None).ok()?;
            url.set_username("").ok()?;
            url.set_query(None);
            url.set_fragment(None);
            Some(url.to_string())
        });
    *value = json!(clean);
}
