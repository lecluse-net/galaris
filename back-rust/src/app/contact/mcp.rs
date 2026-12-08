//! Read-only Contact tools. Service approval and address-book access are independent.

use serde::Deserialize;
use serde_json::{Map, Value, json};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use crate::app::{
    agent::{contracts::InferenceError, directory::active_team_agent_ids},
    services::native_capabilities::{ContactDelegation, contact_read_delegation},
};

pub(crate) use crate::app::services::native_capabilities::ContactTool as Tool;

use super::directory;

pub(crate) enum ReadError {
    InvalidArguments,
    OutsideScope,
    NotFound,
    Operation,
}

pub(crate) struct Permit {
    tool: Tool,
    caller: i32,
    delegation: ContactDelegation,
}

pub(crate) fn schema(tool: Tool) -> Value {
    match tool {
        Tool::List => json!({
            "type": "object", "additionalProperties": false,
            "properties": {
                "query": {"type": "string", "maxLength": 500, "default": ""},
                "limit": {"type": "integer", "minimum": 1, "maximum": 500, "default": 50},
                "offset": {"type": "integer", "minimum": 0, "default": 0},
                "owner_agent_id": {
                    "anyOf": [{"type": "integer", "exclusiveMinimum": 0}, {"type": "null"}],
                    "default": null
                }
            }
        }),
        Tool::Get => json!({
            "type": "object", "additionalProperties": false,
            "properties": {"contact_id": {"type": "string", "format": "uuid"}},
            "required": ["contact_id"]
        }),
    }
}

#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
struct List {
    query: String,
    limit: i64,
    offset: i64,
    owner_agent_id: Option<i32>,
}

impl Default for List {
    fn default() -> Self {
        Self {
            query: String::new(),
            limit: 50,
            offset: 0,
            owner_agent_id: None,
        }
    }
}

impl List {
    fn validate(&self) -> Result<(), ReadError> {
        if self.query.chars().count() > 500
            || self.query.contains('\0')
            || !(1..=500).contains(&self.limit)
            || self.offset < 0
            || self.owner_agent_id.is_some_and(|id| id < 1)
        {
            Err(ReadError::InvalidArguments)
        } else {
            Ok(())
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Get {
    contact_id: Uuid,
}

pub(crate) async fn authorize(
    tx: &mut Transaction<'_, Postgres>,
    caller: i32,
    tool: Tool,
) -> Result<Permit, InferenceError> {
    let delegation = contact_read_delegation(tx, caller, tool).await?;
    Ok(Permit {
        tool,
        caller,
        delegation,
    })
}

impl Permit {
    async fn owners(
        &self,
        tx: &mut Transaction<'_, Postgres>,
    ) -> Result<Option<Vec<i32>>, ReadError> {
        Ok(match self.delegation {
            ContactDelegation::Personal => Some(vec![self.caller]),
            ContactDelegation::Team => Some(
                active_team_agent_ids(tx, self.caller)
                    .await
                    .map_err(|_| ReadError::Operation)?,
            ),
            ContactDelegation::All => None,
        })
    }

    pub(crate) async fn read(
        self,
        tx: &mut Transaction<'_, Postgres>,
        arguments: Map<String, Value>,
    ) -> Result<Value, ReadError> {
        match self.tool {
            Tool::List => {
                let input: List = serde_json::from_value(Value::Object(arguments))
                    .map_err(|_| ReadError::InvalidArguments)?;
                input.validate()?;
                let mut owners = self.owners(tx).await?;
                if let Some(owner) = input.owner_agent_id {
                    if owners.as_ref().is_some_and(|scope| !scope.contains(&owner)) {
                        return Err(ReadError::OutsideScope);
                    }
                    owners = Some(vec![owner]);
                }
                let page = directory::list_for_owners(
                    tx,
                    owners.as_deref(),
                    &input.query,
                    input.limit,
                    input.offset,
                )
                .await
                .map_err(|_| ReadError::Operation)?;
                serde_json::to_value(page).map_err(|_| ReadError::Operation)
            }
            Tool::Get => {
                let input: Get = serde_json::from_value(Value::Object(arguments))
                    .map_err(|_| ReadError::InvalidArguments)?;
                let owners = self.owners(tx).await?;
                let contact = directory::get_for_owners(tx, owners.as_deref(), input.contact_id)
                    .await
                    .map_err(|_| ReadError::Operation)?
                    .ok_or(ReadError::NotFound)?;
                serde_json::to_value(contact).map_err(|_| ReadError::Operation)
            }
        }
    }
}
