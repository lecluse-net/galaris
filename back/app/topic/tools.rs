//! Topic tools share live account checks and the HTTP edit service.

use chrono::Utc;
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use super::catalogue;
use crate::app::{
    agent,
    connection::runtime,
    connection::capabilities::{self, Capability, Kind, State},
    document::agent_topic_resources,
    harness::contracts::InferenceError,
    harnesses::configuration::{ReadError, load_for_execution},
};

#[derive(Clone, Copy)]
pub(crate) enum Operation {
    List,
    Items,
    Create,
}

impl Operation {
    pub(crate) const ALL: [Self; 3] = [Self::List, Self::Items, Self::Create];

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Create => "topic_create",
            Self::List => "topic_list",
            Self::Items => "topic_items_list",
        }
    }

    pub(crate) fn description(self) -> &'static str {
        match self {
            Self::Create => "Create a global Topic with a title, description and keywords.",
            Self::List => {
                "List Topics with resource URIs, revisions and monthly activity for this agent."
            }
            Self::Items => "List accessible items assigned or linked to an authorized Topic.",
        }
    }

    pub(crate) fn definition(self) -> Value {
        let mut properties = json!({
            "offset":{"type":"integer","minimum":0,"default":0},
            "limit":{"type":"integer","minimum":1,"maximum":500,"default":50}
        });
        let required = match self {
            Self::Create => {
                properties = super::change::draft_schema();
                json!(["title"])
            }
            Self::List => {
                properties["search"] = json!({"type":["string","null"],"maxLength":500});
                json!([])
            }
            Self::Items => {
                properties["topic_id"] = json!({"type":"string","format":"uuid"});
                properties["item_type"] = json!({"type":["string","null"],
                    "enum":[null,"work","message","conversation_round","voice_turn","memory","document"]});
                json!(["topic_id"])
            }
        };
        json!({
            "name":self.name(), "description":self.description(), "outputSchema":{"type":"object","additionalProperties":true},
            "inputSchema":{"type":"object","properties":properties,"required":required,"additionalProperties":false},
            "annotations":{"readOnlyHint":!matches!(self,Self::Create),"destructiveHint":false,"idempotentHint":!matches!(self,Self::Create),"openWorldHint":false}
        })
    }
}

async fn binding(
    db: &mut Transaction<'_, Postgres>,
    agent: i32,
    read: Operation,
) -> Result<Option<(i32, i32, i32)>, InferenceError> {
    let owner = agent::lock_active_internal_manager(db, agent)
        .await
        .map_err(|_| InferenceError::Storage)?;
    let Some(owner) = owner else {
        return Ok(None);
    };
    match load_for_execution(db, "internal").await {
        Ok(policy) if policy.disabled_capabilities.contains("execute") => return Ok(None),
        Ok(_) => {}
        Err(ReadError::InvalidStoredPolicy) => return Ok(None),
        Err(ReadError::Database(_)) => return Err(InferenceError::Storage),
    }
    let service = capabilities::lock_service_policy_by_code(db, "topic")
        .await
        .map_err(|_| InferenceError::Storage)?;
    let Some(service) = service else {
        return Ok(None);
    };
    let account = runtime::lock_active_account(db, agent, service, "topic")
        .await
        .map_err(|_| InferenceError::Storage)?;
    let Some(account) = account else {
        return Ok(None);
    };
    if matches!(read, Operation::Create)
        && !crate::core::authorize::lock_any(db, owner, None, &["TOPIC_EDIT"])
            .await
            .map_err(|_| InferenceError::Storage)?
    {
        return Ok(None);
    }
    let capability = Capability {
        name: read.name(),
        kind: Kind::Tool,
        default: State::Enabled,
        native: true,
    };
    let policy = capabilities::resolve(&mut **db, account, service, capability)
        .await
        .map_err(|_| InferenceError::Storage)?;
    Ok((policy.effective_state == State::Enabled).then_some((owner, service, account)))
}

impl Operation {
    pub(crate) async fn account(
        self,
        db: &mut Transaction<'_, Postgres>,
        agent: i32,
    ) -> Result<(i32, i32), InferenceError> {
        binding(db, agent, self)
            .await?
            .map(|(_, s, c)| (s, c))
            .ok_or(InferenceError::Forbidden)
    }
}
#[cfg(test)]
pub(crate) async fn authorize(
    db: &mut Transaction<'_, Postgres>,
    agent: i32,
    read: Operation,
) -> Result<bool, InferenceError> {
    Ok(binding(db, agent, read).await?.is_some())
}

fn limit() -> i64 {
    50
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListArgs {
    search: Option<String>,
    #[serde(default)]
    offset: i64,
    #[serde(default = "limit")]
    limit: i64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ItemArgs {
    topic_id: String,
    item_type: Option<String>,
    #[serde(default)]
    offset: i64,
    #[serde(default = "limit")]
    limit: i64,
}

fn invalid() -> InferenceError {
    InferenceError::InvalidRequest("Invalid Topic tool arguments.")
}

pub(crate) async fn authorize_observation(
    db: &mut Transaction<'_, Postgres>, agent: i32, tool: Operation,
    args: &serde_json::Map<String, Value>, result: &Value,
) -> Result<(), InferenceError> {
    let denied = InferenceError::Forbidden;
    let (user, _, _) = binding(db, agent, tool).await?.ok_or(denied)?;
    let parse = |v: &Value| v.as_str().and_then(|id| Uuid::parse_str(id.trim()).ok()).ok_or(denied);
    let items = result["items"].as_array().ok_or(denied)?;
    match tool {
        Operation::List => {
            let ids = items.iter().map(|row| parse(&row["id"])).collect::<Result<Vec<_>, _>>()?;
            if !super::read::lock_topics(db, &ids).await.map_err(|_| InferenceError::Storage)? {
                return Err(denied);
            }
            let mut observed = std::collections::BTreeSet::new();
            for (row, id) in items.iter().zip(&ids) {
                for field in ["documents", "datasets"] {
                    for doc in row[field].as_array().into_iter().flatten() {
                        observed.insert((*id, parse(&doc["id"])?));
                    }
                }
            }
            if !observed.is_empty() {
                let allowed = agent_topic_resources(db, &ids, user, agent).await
                    .map_err(|_| InferenceError::Storage)?;
                for row in allowed { observed.remove(&(row.topic_id, row.id)); }
            }
            observed.is_empty().then_some(()).ok_or(denied)
        }
        Operation::Items => {
            let id = parse(args.get("topic_id").ok_or(denied)?)?;
            if !super::lock_existing(db, id).await.map_err(|_| InferenceError::Storage)? {
                return Err(denied);
            }
            super::content::authorize_items(db, agent, user, id, items).await
        }
        Operation::Create => Err(denied),
    }
}

pub(crate) async fn execute(
    db: &mut Transaction<'_, Postgres>,
    agent: i32,
    tool: Operation,
    arguments: Value,
) -> Result<Value, InferenceError> {
    let (user, _, _) = binding(db, agent, tool)
        .await?
        .ok_or(InferenceError::Forbidden)?;
    match tool {
        Operation::Create => super::change::create(db, user, arguments).await,
        Operation::List => {
            let args: ListArgs = serde_json::from_value(arguments).map_err(|_| invalid())?;
            if args
                .search
                .as_deref()
                .is_some_and(|q| q.chars().count() > 500 || q.contains('\0'))
                || args.offset < 0
                || !(1..=500).contains(&args.limit)
            {
                return Err(invalid());
            }
            let timezone = std::env::var("TZ")
                .ok()
                .and_then(|value| value.trim().parse().ok())
                .unwrap_or(chrono_tz::UTC);
            let month = catalogue::Month::select(None, Utc::now(), timezone).ok_or_else(invalid)?;
            let mut page = catalogue::page(
                db,
                catalogue::Scope {
                    user,
                    global: false,
                },
                Some(agent),
                month,
                args.search.as_deref(),
                args.offset,
                args.limit,
            )
            .await
            .map_err(|_| InferenceError::Storage)?;
            let ids = page.topic_ids();
            let resources = agent_topic_resources(db, &ids, user, agent)
                .await
                .map_err(|_| InferenceError::Storage)?;
            page.attach_documents(resources);
            let mut response = serde_json::to_value(page).map_err(|_| InferenceError::Storage)?;
            if let Some(items) = response["items"].as_array_mut() {
                for (topic, id) in items.iter_mut().zip(ids) {
                    topic["resource_uri"] = json!(format!("galaris://topic/{id}"));
                }
            }
            Ok(response)
        }
        Operation::Items => {
            let args: ItemArgs = serde_json::from_value(arguments).map_err(|_| invalid())?;
            let kind = args
                .item_type
                .map(|value| value.trim().to_ascii_lowercase());
            if kind.as_deref().is_some_and(|value| {
                !matches!(
                    value,
                    "work"
                        | "message"
                        | "conversation_round"
                        | "voice_turn"
                        | "memory"
                        | "document"
                )
            }) || args.offset < 0
                || !(1..=500).contains(&args.limit)
            {
                return Err(invalid());
            }
            let id = Uuid::parse_str(args.topic_id.trim()).map_err(|_| invalid())?;
            if !super::lock_existing(db, id).await.map_err(|_| InferenceError::Storage)? {
                return Err(InferenceError::Unavailable("Topic not found."));
            }
            super::content::items(db, agent, user, id, kind, args.offset, args.limit, None).await
        }
    }
}

#[cfg(test)]
mod tests;
