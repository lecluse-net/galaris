//! Python's consent snapshot for the built-in Agent Service configuration.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::FromRow;

use super::{InferenceError, PolicyScope, Tx, storage};

const MANAGEMENT: &str = "services.management_scope";
const MODES: &[&str] = &["usage", "team", "all"];

pub(super) struct AgentConfiguration {
    pub(super) label: String,
    pub(super) tool: Value,
    pub(super) params: BTreeMap<String, String>,
}

#[derive(FromRow)]
struct AgentService {
    label: String,
    can_disable: bool,
    connection_schema: Value,
    protocols: Value,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
struct ConnectionSchema {
    params: BTreeMap<String, Parameter>,
}

#[derive(Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
struct Parameter {
    #[serde(rename = "type")]
    kind: String,
    widget: String,
    required: bool,
    default: String,
    description: String,
    order: Option<i32>,
    label: String,
    builtin: bool,
    options: Vec<Choice>,
}

impl Default for Parameter {
    fn default() -> Self {
        Self {
            kind: "string".into(),
            widget: String::new(),
            required: true,
            default: String::new(),
            description: String::new(),
            order: None,
            label: String::new(),
            builtin: false,
            options: Vec::new(),
        }
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Choice {
    value: String,
    #[serde(default)]
    label: String,
}

/// This action can describe the native Agent Service and its management scope.
/// Other protocol settings and parameter schemas require their own projection.
pub(super) async fn load(
    db: &mut Tx<'_>,
    scope: PolicyScope,
) -> Result<AgentConfiguration, InferenceError> {
    load_managed(db, scope, "agent").await
}
pub(super) async fn load_managed(
    db: &mut Tx<'_>,
    scope: PolicyScope,
    code: &str,
) -> Result<AgentConfiguration, InferenceError> {
    if code == "chat" {
        return internal_chat(db, scope).await;
    }
    let service = sqlx::query_as::<_, AgentService>(
        "SELECT label, can_disable, connection_schema,
           jsonb_build_object('mcp',mcp_config,'rest',rest_config,'file_share',file_share_config,
           'messenger',messenger_config,'mail',mail_config,'calendar',calendar_config,
           'listener',listener_config,'work',work_config,'carddav',carddav_config) AS protocols
         FROM public.services WHERE id=$1 AND code=$2 FOR SHARE",
    )
    .bind(scope.service_id)
    .bind(code)
    .fetch_optional(&mut **db)
    .await
    .map_err(storage)?
    .ok_or(InferenceError::Forbidden)?;
    let values = sqlx::query_as::<_, (String, String)>(
        "SELECT param_name, param_value FROM public.connection_params
         WHERE connection_id = $1 AND param_value IS NOT NULL AND param_value <> ''
         FOR SHARE",
    )
    .bind(scope.connection_id)
    .fetch_all(&mut **db)
    .await
    .map_err(storage)?;
    project(service, values, code)
}

/// Internal Chat has its own messenger configuration and channel switch.
/// Bind both to the consent without admitting another messaging provider.
async fn internal_chat(
    db: &mut Tx<'_>,
    scope: PolicyScope,
) -> Result<AgentConfiguration, InferenceError> {
    let (label, tool): (String, Value) = sqlx::query_as(
        "SELECT label, jsonb_build_object('code',code,'can_disable',can_disable,
             'messenger',messenger_config,'connection',connection_schema,
             'channel',global_params->'chat.channel_enabled')
         FROM public.services WHERE id=$1 AND code='chat'
           AND messenger_config->>'service'='internal' FOR SHARE",
    )
    .bind(scope.service_id)
    .fetch_optional(&mut **db)
    .await
    .map_err(storage)?
    .ok_or(InferenceError::Forbidden)?;
    let params = sqlx::query_as::<_, (String, String)>(
        "SELECT param_name,param_value FROM public.connection_params
         WHERE connection_id=$1 AND param_name IN ('chat.channel_enabled','services.management_scope')
           AND param_value IS NOT NULL FOR SHARE",
    )
    .bind(scope.connection_id)
    .fetch_all(&mut **db)
    .await
    .map_err(storage)?
    .into_iter()
    .collect();
    Ok(AgentConfiguration { label, tool, params })
}

fn project(
    service: AgentService,
    values: Vec<(String, String)>,
    code: &str,
) -> Result<AgentConfiguration, InferenceError> {
    let modes: &[&str] = match code {
        "multimedia" | "topic" | "calendar" | "lab" | "goal" | "service" | "process" | "skills" | "document" => &crate::app::services::service_catalogue::SCOPES,
        "agent" => MODES,
        _ => return Err(InferenceError::Forbidden),
    };
    let schema: ConnectionSchema =
        serde_json::from_value(service.connection_schema).map_err(|_| InferenceError::Forbidden)?;
    if values
        .iter()
        .any(|(name, value)| name == MANAGEMENT && !modes.contains(&value.as_str()))
    {
        return Err(InferenceError::Forbidden);
    }
    if let Some(definition) = schema.params.get(MANAGEMENT) {
        let choices: BTreeSet<_> = definition
            .options
            .iter()
            .map(|option| option.value.as_str())
            .collect();
        if definition.kind != "string"
            || choices.len() != definition.options.len()
            || !choices.iter().all(|value| modes.contains(value))
            || (!choices.is_empty()
                && !definition.default.is_empty()
                && !choices.contains(definition.default.as_str()))
        {
            return Err(InferenceError::Forbidden);
        }
    }
    // Additional protocols and local values are part of the private
    // approval fingerprint. Their presence does not change the grant.
    let mut tool = json!({
        "code": code, "can_disable": service.can_disable,
        "mcp": null, "rest": null, "file_share": null, "messenger": null,
        "listener": null, "mail": null, "calendar": null, "work": null,
        "connection": schema, "has_api": false, "has_mail": false, "has_calendar": false,
    });
    if let Some(fields) = service.protocols.as_object() {
        for (name, value) in fields {
            if !value.is_null() {
                tool[name] = value.clone();
            }
        }
        tool["has_api"] = json!(!tool["rest"].is_null());
        tool["has_mail"] = json!(!tool["mail"].is_null());
        tool["has_calendar"] = json!(!tool["calendar"].is_null());
    }
    Ok(AgentConfiguration {
        label: service.label,
        tool,
        params: values.into_iter().collect(),
    })
}

#[cfg(test)]
#[path = "../../tests/team_directory/approval/configuration/mod.rs"]
mod tests;

pub(super) async fn file_sharing(
    db: &mut Tx<'_>,
    scope: PolicyScope,
) -> Result<AgentConfiguration, InferenceError> {
    // The native Data operation consumes no protocol parameters. Bind its
    // definition without importing credentials or remote provider settings.
    let (label,tool)=sqlx::query_as::<_,(String,Value)>("SELECT label,jsonb_build_object('code',code,'can_disable',can_disable,'connection',connection_schema,'file_share',file_share_config) FROM public.services WHERE id=$1 AND code='file_sharing' AND coalesce(mcp_config,'null'::jsonb)='null'::jsonb AND coalesce(rest_config,'null'::jsonb)='null'::jsonb FOR SHARE")
 .bind(scope.service_id).fetch_optional(&mut **db).await.map_err(storage)?.ok_or(InferenceError::Forbidden)?;
    Ok(AgentConfiguration {
        label,
        tool,
        params: BTreeMap::new(),
    })
}
