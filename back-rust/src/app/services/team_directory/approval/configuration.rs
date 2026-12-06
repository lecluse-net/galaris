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
    let service = sqlx::query_as::<_, AgentService>(
        "SELECT label, can_disable, connection_schema FROM public.services
         WHERE id = $1 AND code = 'agent'
           AND COALESCE(mcp_config, 'null'::jsonb) = 'null'::jsonb
           AND COALESCE(rest_config, 'null'::jsonb) = 'null'::jsonb
           AND COALESCE(file_share_config, 'null'::jsonb) = 'null'::jsonb
           AND COALESCE(messenger_config, 'null'::jsonb) = 'null'::jsonb
           AND COALESCE(mail_config, 'null'::jsonb) = 'null'::jsonb
           AND COALESCE(calendar_config, 'null'::jsonb) = 'null'::jsonb
           AND COALESCE(listener_config, 'null'::jsonb) = 'null'::jsonb
           AND COALESCE(task_config, 'null'::jsonb) = 'null'::jsonb
           AND octet_length(connection_schema::text) <= 16384",
    )
    .bind(scope.service_id)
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
    project(service, values)
}

fn project(
    service: AgentService,
    values: Vec<(String, String)>,
) -> Result<AgentConfiguration, InferenceError> {
    let schema: ConnectionSchema =
        serde_json::from_value(service.connection_schema).map_err(|_| InferenceError::Forbidden)?;
    if schema.params.keys().any(|name| name != MANAGEMENT)
        || values
            .iter()
            .any(|(name, value)| name != MANAGEMENT || !MODES.contains(&value.as_str()))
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
            || !choices.iter().all(|value| MODES.contains(value))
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
            "code": "agent", "can_disable": service.can_disable,
            "mcp": null, "rest": null, "file_share": null, "messenger": null,
            "listener": null, "mail": null, "calendar": null, "task": null,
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
            },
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
                    "2d234c1c0533c237ca349a935a1bd6877b15af54f1beef305c92b052a56d0106",
                    "5f0ebc5287dfc1fe0638c54ff89f35bbec0014cc3dbf0727edbff70073679f68",
                    "00f06a1d417efcfd4e6c9a438d5aaa56940c9c0a5bc1f4147a0fe7185133c69a",
                ],
            ),
            (
                members,
                r#"{"kind":null,"limit":50,"offset":0,"search":"Équipe","team_id":41}"#,
                [
                    "f25e45344c064fed5a11c899c43908851cc23285427be43e0f51206103df7575",
                    "91110ee716337013393d15c643dadb4d5d93741e9126686c6523ee26b3035f85",
                    "442808194d797afb769f0e9f7a834fc4983ce8d68444bbde82c011f7ebf3af59",
                    "6f1db08dc527d8bc642fa464a2a7215c09f949ce90b2e53838de76498932b32f",
                    "8227c534415442e2a1534bf849b631467c6619390fb264015982f5abd3c95559",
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
