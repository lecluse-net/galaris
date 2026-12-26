//! ServiceAdmin's connection list authorizes one operation; Connections owns its rows.

use serde::Deserialize;
use serde_json::{Map, Value, json};
use sqlx::{Postgres, Transaction};

use crate::app::{
    agent::directory::active_team_agent_ids,
    connection::delegated_catalogue::{self as catalogue, DEFAULT_LIMIT, Filters, MAX_LIMIT},
    harness::contracts::InferenceError,
};

use super::{
    native_capabilities::SERVICE_CONNECTION_LIST,
    service_catalogue::{Grant, Scope, authorize_scope},
};

pub(crate) struct Permit {
    caller: i32,
    pub(crate) grant: Grant,
}

pub(crate) async fn authorize(
    tx: &mut Transaction<'_, Postgres>,
    caller: i32,
) -> Result<Permit, InferenceError> {
    let scope = authorize_scope(tx, caller, &SERVICE_CONNECTION_LIST).await?;
    Ok(Permit {
        caller,
        grant: scope,
    })
}

pub(crate) fn schema() -> Value {
    json!({
        "type":"object", "additionalProperties":false,
        "properties":{
            "service_code":{"type":["string","null"]},
            "agent_id":{"type":["integer","null"],"minimum":1},
            "active":{"type":["boolean","null"]},
            "offset":{"type":"integer","minimum":0,"default":0},
            "limit":{"type":"integer","minimum":1,"maximum":MAX_LIMIT,"default":DEFAULT_LIMIT},
        },
    })
}

#[derive(Deserialize)]
#[serde(default)]
struct Request {
    service_code: Option<String>,
    agent_id: Option<i32>,
    active: Option<bool>,
    offset: i64,
    limit: i64,
}

impl Default for Request {
    fn default() -> Self {
        Self {
            service_code: None,
            agent_id: None,
            active: None,
            offset: 0,
            limit: DEFAULT_LIMIT,
        }
    }
}

pub(crate) enum ReadError {
    InvalidArguments,
    OutsideScope,
    NotFound,
    Storage,
}

impl Permit {
    async fn members(&self, tx: &mut Transaction<'_, Postgres>) -> Result<Option<Vec<i32>>, InferenceError> {
        Ok(match self.grant.scope {
            Scope::Personal => Some(vec![self.caller]),
            Scope::Team => Some(active_team_agent_ids(tx, self.caller).await.map_err(|_| InferenceError::Storage)?),
            Scope::All => None,
        })
    }

    pub(crate) async fn authorize_observation(
        self, tx: &mut Transaction<'_, Postgres>, args: &Map<String, Value>, result: &Value,
    ) -> Result<(), InferenceError> {
        let denied = InferenceError::Forbidden;
        let members = self.members(tx).await?;
        if let Some(target) = args.get("agent_id").and_then(Value::as_i64)
            && members.as_ref().is_some_and(|ids| !ids.iter().any(|&v| i64::from(v) == target))
        {
            return Err(denied);
        }
        let page: Value = serde_json::from_str(result.as_str().ok_or(denied)?).map_err(|_| denied)?;
        catalogue::visible_accounts(tx, members.as_deref(), &page["items"]).await
            .map_err(|_| InferenceError::Storage)?.then_some(()).ok_or(denied)
    }

    pub(crate) async fn read(
        self,
        tx: &mut Transaction<'_, Postgres>,
        arguments: Map<String, Value>,
    ) -> Result<String, ReadError> {
        let request: Request = serde_json::from_value(Value::Object(arguments))
            .map_err(|_| ReadError::InvalidArguments)?;
        if request.offset < 0
            || !(1..=MAX_LIMIT).contains(&request.limit)
            || request.agent_id.is_some_and(|id| id <= 0)
            || request.service_code.as_deref().is_some_and(|code| {
                code.is_empty() || code.chars().count() > 100 || code.contains('\0')
            })
        {
            return Err(ReadError::InvalidArguments);
        }
        let members = self.members(tx).await.map_err(|_| ReadError::Storage)?;
        if let (Some(target), Some(members)) = (request.agent_id, members.as_ref())
            && !members.contains(&target)
        {
            return Err(ReadError::OutsideScope);
        }
        let page = catalogue::list(
            tx,
            members.as_deref(),
            Filters {
                service_code: request.service_code.as_deref(),
                agent_id: request.agent_id,
                active: request.active,
                offset: request.offset,
                limit: request.limit,
            },
        )
        .await
        .map_err(|_| ReadError::Storage)?;
        // Auth holds the exact grant for this transaction. Team membership can
        // change separately, so never return stale rows OR stale counts when
        // the owning directory reports a different membership after the read.
        if matches!(self.grant.scope, Scope::Team)
            && Some(
                active_team_agent_ids(tx, self.caller)
                    .await
                    .map_err(|_| ReadError::Storage)?,
            ) != members
        {
            return Err(ReadError::OutsideScope);
        }
        let page = page.ok_or(ReadError::NotFound)?;
        Ok(json!({"success":true,"total":page.total,"offset":page.offset,"limit":page.limit,"items":page.items}).to_string())
    }
}
