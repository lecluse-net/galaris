//! Contact tools. Service approval and address-book access are independent.

use serde::Deserialize;
use serde_json::{Map, Value, json};
use sqlx::{Acquire, Postgres, Transaction};
use uuid::Uuid;

use crate::app::{
    agent::directory::active_team_agent_ids,
    harness::contracts::InferenceError,
    services::native_capabilities::{ContactDelegation, contact_delegation},
};

pub(crate) use crate::app::services::native_capabilities::ContactTool as Tool;

use super::{directory, edits};
use crate::core::http::ApiError;

pub(crate) enum ReadError {
    InvalidArguments,
    OutsideScope,
    NotFound,
    Operation,
    Conflict,
}

pub(crate) struct Permit {
    pub(crate) service: i32,
    pub(crate) connection: i32,
    tool: Tool,
    caller: i32,
    pub(crate) delegation: ContactDelegation,
}

pub(crate) fn schema(tool: Tool) -> Value {
    let mut schema = match tool {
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
        Tool::Create | Tool::Update => write_schema(tool),
    };
    schema["properties"]["address_book_connection_id"] = json!({"type":"integer","minimum":1,
        "description":"Explicit shared personal address book connection. Requires a current resource grant."});
    if matches!(tool, Tool::Update) {
        schema["properties"]["expected_revision"] = json!({"type":"integer","minimum":1});
    }
    schema["properties"]["service_code"] = json!({"type":"string","description":"Exact service code for a CardDAV connection. Supply address_book_connection_id and the provider locator as contact_id."});
    if !matches!(tool, Tool::List) {
        schema["properties"]["contact_id"] = json!({"type":"string","minLength":1});
    }
    if matches!(tool, Tool::Update | Tool::Create) {
        let required = schema.as_object_mut().unwrap().remove("required").unwrap();
        schema["properties"]["vcard"] = json!({"type":"string","description":"Complete CardDAV vCard, preserving unknown fields."});
        let mut remote = json!([
            "service_code",
            "address_book_connection_id",
            "contact_id",
            "vcard"
        ]);
        if matches!(tool, Tool::Update) {
            schema["properties"]["etag"] = json!({"type":"string"});
            remote.as_array_mut().unwrap().push(json!("etag"));
        }
        schema["anyOf"] = json!([{"required":required},{"required":remote}]);
    }
    schema
}

fn write_schema(tool: Tool) -> Value {
    let optional = |max| json!({"type":"string","maxLength":max,"default":""});
    let coordinates = json!({
        "type":"object","additionalProperties":false,
        "properties":{
            "phone_numbers":{"type":"array","maxItems":50,"items":{
                "type":"object","additionalProperties":false,"required":["number"],
                "properties":{"number":{"type":"string","minLength":3,"maxLength":80},
                    "label":optional(80),"country":optional(100)}
            }},
            "postal_addresses":{"type":"array","maxItems":50,"items":{
                "type":"object","additionalProperties":false,
                "properties":{"label":optional(80),"street":optional(1000),"postal_code":optional(50),
                    "city":optional(200),"region":optional(200),"country":optional(100)}
            }}
        }
    });
    let mut schema = json!({
        "type":"object","additionalProperties":false,"required":["display_name"],
        "properties":{
            "display_name":{"type":"string","minLength":1,"maxLength":500},
            "coordinates":{"anyOf":[coordinates,{"type":"null"}],"default":null}
        }
    });
    if matches!(tool, Tool::Create) {
        schema["properties"]["email"] =
            json!({"anyOf":[{"type":"string","maxLength":320},{"type":"null"}],"default":null});
        schema["properties"]["owner_agent_id"] = json!({"anyOf":[{"type":"integer","exclusiveMinimum":0},{"type":"null"}],"default":null});
    } else {
        schema["required"] = json!(["contact_id", "display_name"]);
        schema["properties"]["contact_id"] = json!({"type":"string","format":"uuid"});
    }
    schema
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
    let (service, connection, delegation) = contact_delegation(tx, caller, tool).await?;
    Ok(Permit {
        service,
        connection,
        tool,
        caller,
        delegation,
    })
}

impl Permit {
    pub(crate) async fn owners(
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

    pub(crate) async fn call_with_key(
        self,
        tx: &mut Transaction<'_, Postgres>,
        arguments: Map<String, Value>,
        encryption: Option<&crate::core::params::crypto::Encryption>,
    ) -> Result<Value, ReadError> {
        if arguments.contains_key("service_code") {
            return Box::pin(super::carddav::delegated(
                tx,
                self.caller,
                self.tool,
                Value::Object(arguments),
                encryption,
            ))
            .await
            .map_err(write_error);
        }
        self.call(tx, arguments).await
    }

    pub(crate) async fn call(
        self,
        tx: &mut Transaction<'_, Postgres>,
        arguments: Map<String, Value>,
    ) -> Result<Value, ReadError> {
        if arguments.contains_key("address_book_connection_id") {
            return super::books::delegated(tx, self.caller, self.tool, arguments)
                .await
                .map_err(write_error);
        }
        match self.tool {
            Tool::Create | Tool::Update => self.write(tx, arguments).await,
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

    async fn write(
        self,
        tx: &mut Transaction<'_, Postgres>,
        mut arguments: Map<String, Value>,
    ) -> Result<Value, ReadError> {
        if arguments
            .get("display_name")
            .and_then(Value::as_str)
            .is_none_or(|name| name.is_empty() || name.chars().count() > 500)
            || arguments
                .get("email")
                .and_then(Value::as_str)
                .is_some_and(|email| email.chars().count() > 320)
            || arguments.contains_key("split_identity_ids")
            || arguments.contains_key("expected_identity_ids")
        {
            return Err(ReadError::InvalidArguments);
        }
        let (owner, contact) = if matches!(self.tool, Tool::Create) {
            let owner = match arguments.remove("owner_agent_id") {
                None | Some(Value::Null) => self.caller,
                Some(value) => serde_json::from_value::<i32>(value)
                    .ok()
                    .filter(|id| *id > 0)
                    .ok_or(ReadError::InvalidArguments)?,
            };
            arguments.insert("agent_id".into(), json!(owner));
            (owner, None)
        } else {
            let contact = arguments
                .remove("contact_id")
                .and_then(|value| serde_json::from_value::<Uuid>(value).ok())
                .ok_or(ReadError::InvalidArguments)?;
            let owner = directory::owner(tx, contact)
                .await
                .map_err(|_| ReadError::Operation)?
                .ok_or(ReadError::NotFound)?;
            (owner, Some(contact))
        };
        let denied = || {
            if contact.is_some() {
                ReadError::NotFound
            } else {
                ReadError::OutsideScope
            }
        };
        if self
            .owners(tx)
            .await?
            .is_some_and(|scope| !scope.contains(&owner))
        {
            return Err(denied());
        }
        edits::lock_directory(tx, owner)
            .await
            .map_err(|_| ReadError::Operation)?;
        let current = authorize(tx, self.caller, self.tool)
            .await
            .map_err(|_| denied())?;
        if current
            .owners(tx)
            .await?
            .is_some_and(|scope| !scope.contains(&owner))
        {
            return Err(denied());
        }
        let live = crate::app::agent::lock_manager(tx, owner)
            .await
            .map_err(|_| ReadError::Operation)?;
        if live.is_none() {
            return Err(ReadError::NotFound);
        }
        // The MCP transport commits tool errors. Keep partial projections and
        // notifications out of that commit, including a duplicate email race.
        let mut savepoint = tx.begin().await.map_err(|_| ReadError::Operation)?;
        let arguments = Value::Object(arguments);
        let result = if let Some(id) = contact {
            let update =
                serde_json::from_value(arguments).map_err(|_| ReadError::InvalidArguments)?;
            match edits::lock_contact(&mut savepoint, owner, id).await {
                Ok(projection) => edits::update_locked(&mut savepoint, None, owner, projection, update).await,
                Err(error) => Err(error),
            }
        } else {
            let create =
                serde_json::from_value(arguments).map_err(|_| ReadError::InvalidArguments)?;
            edits::create_locked(&mut savepoint, None, create).await
        };
        match result {
            Ok(contact) => {
                let output = serde_json::to_value(contact).map_err(|_| ReadError::Operation)?;
                savepoint.commit().await.map_err(|_| ReadError::Operation)?;
                Ok(output)
            }
            Err(error) => {
                savepoint
                    .rollback()
                    .await
                    .map_err(|_| ReadError::Operation)?;
                Err(write_error(error))
            }
        }
    }
}

fn write_error(error: ApiError) -> ReadError {
    match error.status().as_u16() {
        403 | 404 => ReadError::NotFound,
        409 => ReadError::Conflict,
        422 => ReadError::InvalidArguments,
        _ => ReadError::Operation,
    }
}
