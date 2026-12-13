//! Human admission for the shared scheduler. Keep lineage checks, project
//! attribution, the editable demand, and the publication in one transaction.
use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

use super::{
    Deserialize, LaunchError, Postgres, Transaction, Uuid, WORKER, admit_project, catalog, json,
    normalize_objective, root_scope, supported_language,
};

mod message;
pub(in crate::app::work) use message::normalize as normalize_messages;

#[derive(Deserialize)]
pub(in crate::app::work) struct Draft {
    label: String,
    objective: Option<String>,
    agent_id: Option<i32>,
    pub(in crate::app::work) project_task_uri: Option<String>,
    topic_id: Option<Uuid>,
    goal_id: Option<Uuid>,
    requester_agent_id: Option<i32>,
    parent_id: Option<Uuid>,
    source_work_id: Option<Uuid>,
    status: Option<String>,
    #[serde(default)]
    paused: bool,
    #[serde(default)]
    ai: bool,
    #[serde(default)]
    auto_approve: bool,
    #[serde(default)]
    cost: f64,
    effort: Option<String>,
    feedback: Option<String>,
    forced_route: Option<String>,
    forced_effort: Option<String>,
    reasoning_effort_override: Option<String>,
    messenger_connection_id: Option<i32>,
    message_platform: Option<String>,
    message_group_id: Option<String>,
    messages: Option<Vec<Value>>,
    data: Option<serde_json::Map<String, Value>>,
    dispatch_result: Option<serde_json::Map<String, Value>>,
    execution_result: Option<serde_json::Map<String, Value>>,
    plan: Option<serde_json::Map<String, Value>>,
}

#[derive(sqlx::FromRow)]
struct Origin {
    id: Uuid,
    agent_id: i32,
    topic_id: Option<Uuid>,
    contact_memory_item_id: Option<Uuid>,
    goal_id: Option<Uuid>,
    project_task_id: Option<i32>,
    reasoning_effort_override: Option<String>,
    calendar_trigger_id: Option<String>,
    execution_scope: Option<Value>,
    native_plan: bool,
}

impl Draft {
    fn validate(&self) -> Result<(), LaunchError> {
        if self.label.chars().count() > 400
            || self.label.contains('\0')
            || self.auto_approve
            || self.cost < 0.
            || !self.cost.is_finite()
            || !matches!(self.effort.as_deref(), None | Some("standard" | "high"))
            || !matches!(self.forced_route.as_deref(), None | Some("EXEC" | "PLAN"))
            || !matches!(
                self.forced_effort.as_deref(),
                None | Some("standard" | "high")
            )
            || !matches!(
                self.status.as_deref(),
                None | Some("CREATE" | "DISPATCH" | "PLAN" | "EXEC" | "SUCCESS" | "ERROR")
            )
            || self
                .reasoning_effort_override
                .as_deref()
                .is_some_and(|s| s != "minimal" && catalog::normalized_effort(s) != Some(s))
            || self
                .message_platform
                .as_ref()
                .is_some_and(|s| s.chars().count() > 100)
            || self
                .message_group_id
                .as_ref()
                .is_some_and(|s| s.chars().count() > 512)
            || self.messenger_connection_id.is_some_and(|id| id <= 0)
        {
            return Err(LaunchError::InvalidInput);
        }
        Ok(())
    }

    async fn origins(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        user: i32,
        global: bool,
    ) -> Result<BTreeMap<Uuid, Origin>, LaunchError> {
        let ids: BTreeSet<_> = [self.parent_id, self.source_work_id]
            .into_iter()
            .flatten()
            .collect();
        if ids.is_empty() {
            return Ok(BTreeMap::new());
        }
        if self.project_task_uri.is_some() {
            return Err(LaunchError::NotFound);
        }
        let rows = sqlx::query_as::<_, Origin>(include_str!("admission/origins.sql"))
            .bind(ids.iter().copied().collect::<Vec<_>>())
            .bind(user)
            .bind(global)
            .bind(WORKER)
            .bind(super::super::native_plan::RECEIPT_VERSION)
            .fetch_all(&mut **tx)
            .await?;
        if rows.len() != ids.len() {
            return Err(LaunchError::NotFound);
        }
        if rows.iter().any(|row| row.native_plan) {
            return Err(LaunchError::Conflict);
        }
        Ok(rows.into_iter().map(|row| (row.id, row)).collect())
    }

    async fn authorize(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        agent: i32,
        user: i32,
        global: bool,
    ) -> Result<Option<String>, LaunchError> {
        let language = sqlx::query_scalar::<_, Option<String>>(
            "SELECT u.language FROM public.agents a
            JOIN public.users u ON u.id=$2 AND u.is_active
            WHERE a.id=$1 AND a.deleted_at IS NULL AND (a.user_id=$2 OR $3) FOR SHARE OF a,u",
        )
        .bind(agent)
        .bind(user)
        .bind(global)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(LaunchError::NotFound)?;
        if let Some(requester) = self.requester_agent_id {
            sqlx::query_scalar::<_, i32>(
                "SELECT id FROM public.agents WHERE id=$1 AND deleted_at IS NULL
                AND (user_id=$2 OR $3) FOR SHARE",
            )
            .bind(requester)
            .bind(user)
            .bind(global)
            .fetch_optional(&mut **tx)
            .await?
            .ok_or(LaunchError::NotFound)?;
        }
        if let Some(connection) = self.messenger_connection_id {
            sqlx::query_scalar::<_, i32>(
                "SELECT id FROM public.connections WHERE id=$1 AND agent_id=$2 FOR SHARE",
            )
            .bind(connection)
            .bind(agent)
            .fetch_optional(&mut **tx)
            .await?
            .ok_or(LaunchError::NotFound)?;
        }
        if let Some(topic) = self.topic_id
            && !crate::app::topic::lock_existing(tx, topic).await?
        {
            return Err(LaunchError::NotFound);
        }
        if let Some(goal) = self.goal_id {
            sqlx::query_scalar::<_,Uuid>("SELECT g.id FROM public.goals g JOIN public.agents a ON g.agent_id=a.id
                WHERE g.id=$1 AND g.deleted_at IS NULL AND a.deleted_at IS NULL AND ($2 OR a.user_id=$3) FOR SHARE OF g,a")
                .bind(goal).bind(global).bind(user).fetch_optional(&mut **tx).await?.ok_or(LaunchError::NotFound)?;
        }
        Ok(language)
    }
}

/// The designated Galaris assistant may work on its own behalf, but cannot
/// delegate to, or accept a delegation from, another agent.
async fn check_peers(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    requester: Option<i32>,
    origins: &BTreeMap<Uuid, Origin>,
) -> Result<(), LaunchError> {
    let peers: BTreeSet<_> = requester
        .into_iter()
        .chain(origins.values().map(|o| o.agent_id))
        .filter(|&id| id != agent)
        .collect();
    if peers.is_empty() {
        return Ok(());
    }
    let assistant = sqlx::query_scalar::<_, Option<String>>(
        "SELECT value FROM public.params WHERE name='GALARIS_AGENT_ID' FOR SHARE",
    )
    .fetch_optional(&mut **tx)
    .await?
    .flatten();
    if let Some(assistant) = assistant
        && (assistant == agent.to_string() || peers.iter().any(|p| assistant == p.to_string()))
    {
        return Err(LaunchError::NotFound);
    }
    Ok(())
}

pub(in crate::app::work) async fn admit_draft(
    tx: &mut Transaction<'_, Postgres>,
    user: i32,
    global: bool,
    draft: Draft,
) -> Result<Uuid, LaunchError> {
    draft.validate()?;
    let agent = draft.agent_id.ok_or(LaunchError::NotFound)?;
    let objective = draft
        .objective
        .as_deref()
        .map(normalize_objective)
        .transpose()?;
    let messages = draft
        .messages
        .as_deref()
        .map(message::normalize)
        .transpose()?;
    let language = draft.authorize(tx, agent, user, global).await?;
    let origins = draft.origins(tx, user, global).await?;
    check_peers(tx, agent, draft.requester_agent_id, &origins).await?;
    let parent = draft.parent_id.and_then(|id| origins.get(&id));
    let source = draft.source_work_id.and_then(|id| origins.get(&id));
    // The source supplies causal context, while the parent owns the resource
    // permissions and classification of a delegated step.
    let causal = source.or(parent);
    let goal = draft.goal_id.or_else(|| causal.and_then(|o| o.goal_id));
    let reasoning = draft
        .reasoning_effort_override
        .as_deref()
        .and_then(catalog::normalized_effort)
        .map(str::to_string)
        .or_else(|| causal.and_then(|o| o.reasoning_effort_override.clone()));
    let topic = draft
        .topic_id
        .or_else(|| parent.and_then(|o| o.topic_id))
        .or_else(|| source.and_then(|o| o.topic_id));
    let contact = parent
        .and_then(|o| o.contact_memory_item_id)
        .or_else(|| source.and_then(|o| o.contact_memory_item_id));
    let mut task = admit_project(tx, user, draft.project_task_uri).await?;
    for inherited in origins.values().filter_map(|o| o.project_task_id) {
        if task.is_some_and(|current| current != inherited) {
            return Err(LaunchError::Conflict);
        }
        task = Some(inherited);
    }
    if task.is_some() && !origins.is_empty() {
        crate::core::websocket::notify(tx, "project.invalidate", None, json!({})).await?;
    }
    let id = Uuid::new_v4();
    let demand = objective.as_deref().unwrap_or_default();
    let mut data = Value::Object(draft.data.unwrap_or_default());
    // Never let an admission payload forge execution state or a wider grant.
    data.as_object_mut().unwrap().retain(|k, _| {
        !k.starts_with("_agent_run_")
            && !k.starts_with("native_")
            && !matches!(
                k.as_str(),
                "execution_scope"
                    | "scope_preflights"
                    | "objective_blocker"
                    | "_replacement"
                    | "_replacement_successor"
                    | "authorization_requests"
                    | "delivery_recovery"
            )
    });
    data["_original_demand"] = demand.into();
    if let Some(origin) = parent.or(source) {
        if let Some(value) = origin.execution_scope.as_ref().filter(|v| !v.is_null()) {
            data["execution_scope"] = super::inherited(value)?;
        }
    } else {
        data["execution_scope"] = root_scope(id, demand, 1, draft.message_group_id.as_deref())?;
    }
    if data["calendar_trigger_id"].is_null()
        && let Some(trigger) = causal.and_then(|o| o.calendar_trigger_id.as_ref())
    {
        data["calendar_trigger_id"] = json!(trigger);
    }
    let selected = match supported_language(language.as_deref())
        .or_else(|| supported_language(data["language"].as_str()))
    {
        Some(lang) => lang,
        None => {
            let fallback = sqlx::query_scalar::<_, Option<String>>(
                "SELECT value FROM public.params WHERE name='DEFAULT_LANGUAGE'",
            )
            .fetch_optional(&mut **tx)
            .await?
            .flatten();
            supported_language(fallback.as_deref()).unwrap_or("en")
        }
    };
    data["language"] = selected.into();
    if draft.paused
        && data["pause_reasons"]
            .as_array()
            .is_none_or(|v| v.is_empty())
    {
        data["pause_reasons"] = json!(["user"]);
    }
    let status = draft.status.as_deref().unwrap_or("CREATE");
    let state = if matches!(status, "ERROR" | "SUCCESS") {
        "finished"
    } else if !draft.paused {
        "queue"
    } else if data["pause_reasons"]
        .as_array()
        .is_some_and(|r| r.iter().any(|s| s == "user"))
    {
        "user_pause"
    } else {
        "external_wait"
    };
    sqlx::query(include_str!("admission/insert.sql"))
        .bind(id)
        .bind(draft.label)
        .bind(objective)
        .bind(draft.paused)
        .bind(draft.ai)
        .bind(draft.cost)
        .bind(draft.effort.as_deref().unwrap_or("standard"))
        .bind(draft.feedback)
        .bind(draft.forced_route)
        .bind(draft.forced_effort)
        .bind(reasoning)
        .bind(agent)
        .bind(user)
        .bind(data)
        .bind(task)
        .bind(topic)
        .bind(goal)
        .bind(status)
        .bind(draft.requester_agent_id)
        .bind(draft.parent_id)
        .bind(draft.source_work_id)
        .bind(contact)
        .bind(draft.messenger_connection_id)
        .bind(draft.message_platform)
        .bind(draft.message_group_id)
        .bind(messages)
        .bind(draft.dispatch_result.map(Value::Object))
        .bind(draft.execution_result.map(Value::Object))
        .bind(draft.plan.map(Value::Object))
        .bind(state)
        .execute(&mut **tx)
        .await?;
    crate::core::websocket::notify(tx, "task.create", None, json!({"id":id})).await?;
    Ok(id)
}
