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
        "SELECT label, can_disable, connection_schema FROM public.services
         WHERE id = $1 AND code = $2
           AND COALESCE(mcp_config, 'null'::jsonb) = 'null'::jsonb
           AND COALESCE(rest_config, 'null'::jsonb) = 'null'::jsonb
           AND COALESCE(file_share_config, 'null'::jsonb) = 'null'::jsonb
           AND COALESCE(messenger_config, 'null'::jsonb) = 'null'::jsonb
           AND COALESCE(mail_config, 'null'::jsonb) = 'null'::jsonb
           AND COALESCE(calendar_config, 'null'::jsonb) = 'null'::jsonb
           AND COALESCE(listener_config, 'null'::jsonb) = 'null'::jsonb
           AND COALESCE(work_config, 'null'::jsonb) = 'null'::jsonb
           AND octet_length(connection_schema::text) <= 16384",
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
         LIMIT 2 FOR SHARE",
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
           AND messenger_config->>'service'='internal'
           AND octet_length(connection_schema::text)<=16384
           AND octet_length(messenger_config::text)<=16384 FOR SHARE",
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
    if schema.params.keys().any(|name| name != MANAGEMENT)
        || values
            .iter()
            .any(|(name, value)| name != MANAGEMENT || !modes.contains(&value.as_str()))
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
            || definition.description == "services.connectionParamDescriptions.peerCommunication"
        {
            return Err(InferenceError::Forbidden);
        }
    }
    // Agent's management scope is connection-local. Python excludes it from
    // effective global Service values even when a legacy value is stored there.
    Ok(AgentConfiguration {
        label: service.label,
        tool: json!({
            "code": code, "can_disable": service.can_disable,
            "mcp": null, "rest": null, "file_share": null, "messenger": null,
            "listener": null, "mail": null, "calendar": null, "work": null,
            "connection": schema, "has_api": false, "has_mail": false, "has_calendar": false,
        }),
        params: values.into_iter().collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::super::{
        ApprovalProof, DeepContext, DirectoryApprovalInput, DirectoryApprovalProposal, Owner,
        PolicyMode, PolicySource, Snapshot,
    };
    use super::*;
    use crate::core::params::crypto::Encryption;
    use uuid::Uuid;

    #[test]
    fn team_directory_authorizations_match_the_python_canonical_fingerprints() {
        let encryption = Encryption::from_master_key(
            Some("synthetic shared approval master key for fixtures"),
            false,
        )
        .unwrap();
        let proposal = DirectoryApprovalProposal {
            agent_id: 7,
            operation_id: Uuid::from_u128(4),
            context: DeepContext {
                session_id: Uuid::from_u128(1),
                submission_id: Uuid::from_u128(2),
                room_id: Uuid::from_u128(3),
                requester_user_id: 27,
            }
            .into(),
            scope: PolicyScope {
                service_id: 18,
                connection_id: 19,
            },
            arguments: DirectoryApprovalInput::List(
                serde_json::from_value(json!({"search":"Équipe"})).unwrap(),
            ),
        };
        let members = DirectoryApprovalProposal {
            arguments: DirectoryApprovalInput::Members(
                serde_json::from_value(json!({"team_id":41, "search":"Équipe"})).unwrap(),
            ),
            ..proposal.clone()
        };
        for (proposal, expected_arguments, expected_fingerprints) in [
            (
                proposal,
                r#"{"limit":50,"offset":0,"search":"Équipe"}"#,
                [
                    "a7adf9e8835d2a3ab9f5eb03ff0adcd61d87288479f3ab04fc2ded238b0d7f76",
                    "fa6792d440619ae5b48544f7d0c90e0dcfc7bc166533890e7da44b12573fbef5",
                    "0bdf229ce958ba97b4a6f37cf15121a8490347c83d88eecc19bc4aad43d5476a",
                    "d587a50823d209d8796fae9dd1b6572d2f739e852d8f4df4973b2e9f1dcefbb4",
                    "aee6d089a637030b0b0819db4bfe1d4819889a1c4d9aea4dbfd6b7755455d58f",
                ],
            ),
            (
                members,
                r#"{"kind":null,"limit":50,"offset":0,"search":"Équipe","team_id":41}"#,
                [
                    "f25e45344c064fed5a11c899c43908851cc23285427be43e0f51206103df7575",
                    "91110ee716337013393d15c643dadb4d5d93741e9126686c6523ee26b3035f85",
                    "a21c7af56be1ca27335283545c3b3732b8d483ea53d8e77a6dc2948928700d4d",
                    "37eb9e2fb41e209191cee1c88b32115292f2d9e3533a7fdbe50403cc7dd0bac4",
                    "ce3a3b1e7f30f8a80efcca805dffdb0399d2cc521b9b150ba80ffd293681cc91",
                ],
            ),
        ] {
            let configuration = project(
                AgentService {
                    label: "Synthetic Agent".into(),
                    can_disable: true,
                    connection_schema: json!({}),
                },
                Vec::new(),
                "agent",
            )
            .unwrap();
            let snapshot = Snapshot::new(
                &encryption,
                &proposal,
                proposal.identity(&encryption).unwrap(),
                Owner {
                    user_id: 20,
                    authorization_version: 0,
                },
                PolicyMode::Ask,
                PolicySource::Connection,
                configuration,
            )
            .unwrap();
            let proof = ApprovalProof::new(
                &encryption,
                &proposal,
                Uuid::from_u128(5),
                &snapshot.owner,
                &snapshot.configuration_fingerprint,
            )
            .unwrap();
            assert_eq!(snapshot.arguments, expected_arguments);
            assert_eq!(
                [
                    snapshot.operation_key,
                    snapshot.fingerprint,
                    snapshot.configuration_fingerprint,
                    snapshot.remember_fingerprint,
                    hex::encode(proof.0),
                ],
                expected_fingerprints
            );
        }
    }
}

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
