//! Topic tools share live account checks and the HTTP edit service.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction, types::Json};
use uuid::Uuid;

use super::{catalogue, read};
use crate::app::{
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
    let owner = sqlx::query_scalar::<_, i32>(
        "SELECT manager.id FROM public.agents a
         JOIN public.users manager ON manager.id=a.user_id AND manager.is_active
         WHERE a.id=$1 AND a.deleted_at IS NULL AND a.agent_driver='internal' FOR SHARE OF a,manager",
    )
    .bind(agent)
    .fetch_optional(&mut **db)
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
    let service = sqlx::query_scalar::<_, i32>("SELECT id FROM public.services WHERE code='topic'")
        .fetch_optional(&mut **db)
        .await
        .map_err(|_| InferenceError::Storage)?;
    let Some(service) = service else {
        return Ok(None);
    };
    capabilities::lock_service_policy_read(&mut **db, service)
        .await
        .map_err(|_| InferenceError::Storage)?;
    let accounts = sqlx::query_scalar::<_, i32>(
        "SELECT c.id FROM public.connections c JOIN public.services s ON s.id=c.service_id
         WHERE c.agent_id=$1 AND c.service_id=$2 AND s.code='topic' AND c.active
         ORDER BY c.id LIMIT 2 FOR SHARE OF c,s",
    )
    .bind(agent)
    .bind(service)
    .fetch_all(&mut **db)
    .await
    .map_err(|_| InferenceError::Storage)?;
    let [account] = accounts.as_slice() else {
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
    let policy = capabilities::resolve(&mut **db, *account, service, capability)
        .await
        .map_err(|_| InferenceError::Storage)?;
    Ok((policy.effective_state == State::Enabled).then_some((owner, service, *account)))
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

#[derive(Deserialize, Serialize)]
struct ItemRow {
    item_type: String,
    item_id: Uuid,
    title: String,
    preview: String,
    created_at: DateTime<Utc>,
    metadata: Value,
}

fn preview(text: &str, max_chars: usize) -> String {
    let normalized = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if normalized.chars().count() > max_chars {
        let first = normalized.chars().take(max_chars - 1).collect::<String>();
        format!("{}…", first.trim_end())
    } else {
        normalized
    }
}

fn invalid() -> InferenceError {
    InferenceError::InvalidRequest("Invalid Topic tool arguments.")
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
            read::detail(db, id)
                .await
                .map_err(|_| InferenceError::Storage)?
                .ok_or(InferenceError::Unavailable("Topic not found."))?;
            items(db, agent, user, id, kind, args.offset, args.limit, None).await
        }
    }
}

pub(super) async fn items(
    db: &mut Transaction<'_, Postgres>,
    agent: i32,
    user: i32,
    id: Uuid,
    kind: Option<String>,
    offset: i64,
    limit: i64,
    selected: Option<&[Uuid]>,
) -> Result<Value, InferenceError> {
    let docs = if matches!(kind.as_deref(), None | Some("document")) {
        agent_topic_resources(db, &[id], user, agent)
            .await
            .map_err(|_| InferenceError::Storage)?
            .into_iter()
            .map(|d| d.id)
            .collect::<Vec<_>>()
    } else {
        vec![]
    };
    let (total, Json(rows)): (i64, Json<Vec<ItemRow>>) =
        sqlx::query_as(include_str!("tool_items.sql"))
            .bind(id)
            .bind(kind)
            .bind(offset)
            .bind(limit)
            .bind(agent)
            .bind(&docs)
            .bind(selected)
            .fetch_one(&mut **db)
            .await
            .map_err(|_| InferenceError::Storage)?;
    let items = rows
        .into_iter()
        .map(|mut row| {
            row.preview = preview(&row.preview, 500);
            if row.item_type == "message" {
                let from_text = preview(&row.preview, 120);
                if !from_text.is_empty() {
                    row.title = from_text;
                }
            }
            let mut out =
                serde_json::to_value(row).expect("Topic item has only serializable fields");
            out["topic_id"] = json!(id);
            out
        })
        .collect::<Vec<_>>();
    Ok(json!({"items":items,"total":total,"offset":offset,"limit":limit}))
}

#[cfg(test)]
mod tests;
