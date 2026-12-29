//! Authenticated creation for native text WorkItems.

use serde::Deserialize;
use serde_json::json;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use crate::{
    app::dispatch::{DriverPolicy, human_work_controls},
    core::params::crypto::Encryption,
};

use super::{
    inference::WorkDriver,
    native_text::{
        LaunchError, WORKER, catalog, explicit_exec_effort, is_explicit_plan, plain_objective,
    },
};

mod editorial;
mod process_wait;
pub(crate) use process_wait::dispatch_process_wait;
pub(super) use editorial::generated_objective;

pub(super) fn editorial_html(value: &str) -> Option<String> {
    crate::core::editorial::text_instruction(value).map(|(html, _)| html)
}

#[derive(Default, Deserialize)]
pub(super) struct WorkCreate {
    pub(super) project_task_uri: Option<String>,
    #[serde(default)]
    label: String,
    objective: Option<String>,
    #[serde(default, deserialize_with = "annotations")]
    data: Option<serde_json::Map<String, serde_json::Value>>,
    topic_id: Option<Uuid>,
    // Empty fields from historical clients carry no lineage or permissions.
    #[serde(flatten, deserialize_with = "empty_legacy_fields")]
    _legacy: (),
    agent_id: Option<i32>,
    status: Option<String>,
    forced_route: Option<String>,
    forced_effort: Option<String>,
    reasoning_effort_override: Option<String>,
    effort: Option<String>,
    cost: Option<f64>,
    #[serde(default)]
    paused: bool,
    #[serde(default)]
    ai: bool,
    #[serde(default)]
    auto_approve: bool,
}

fn annotations<'de, D: serde::Deserializer<'de>>(
    input: D,
) -> Result<Option<serde_json::Map<String, serde_json::Value>>, D::Error> {
    let mut fields = Option::<serde_json::Map<String, serde_json::Value>>::deserialize(input)?;
    if let Some(fields) = &mut fields {
        // The server derives grants and lineage. Null placeholders from
        // legacy clients have no authority and are never persisted.
        for key in ["execution_scope", "parent_id", "source_work_id", "requester_agent_id"] {
            if fields.remove(key).is_some_and(|value| !value.is_null()) {
                return Err(serde::de::Error::custom("Work scope and lineage are server-managed"));
            }
        }
    }
    Ok(fields)
}

fn empty_legacy_fields<'de, D: serde::Deserializer<'de>>(input: D) -> Result<(), D::Error> {
    let fields = std::collections::BTreeMap::<String, serde_json::Value>::deserialize(input)?;
    for (name, value) in fields {
        let compatible = match name.as_str() {
            "feedback"
            | "dispatch_result"
            | "execution_result"
            | "goal_id"
            | "parent_id"
            | "source_work_id"
            | "requester_agent_id"
            | "messenger_connection_id"
            | "messenger_message_id"
            | "message_platform"
            | "message_group_id"
            | "contact_memory_item_id"
            | "plan" => value.is_null(),
            "messages" => value.is_null() || value == json!([]),
            _ => false,
        };
        if !compatible {
            return Err(serde::de::Error::custom(
                "Unsupported Work submission metadata",
            ));
        }
    }
    Ok(())
}

/// Passive metadata has no effect on a running Work. Service-owned annotations
/// are still excluded from client input at creation.
pub(super) fn is_annotation(key: &str) -> bool {
    !key.starts_with('_')
        && ![
            "native_",
            "agent_",
            "conversation_",
            "message_",
            "messenger_",
            "goal_",
            "process_",
            "plan_",
            "work_plan",
            "delegat",
            "collab_",
            "execution_",
            "scope_",
            "resolved_by_",
            "amendment_",
            "clarification",
            "organization",
            "input_",
            "authorization_",
            "runtime_",
            "approval_",
            "tool_",
            "pause_",
            "retention_",
        ]
        .iter()
        .any(|prefix| key.starts_with(*prefix))
        && !matches!(
            key,
            "origin"
                | "language"
                | "objective_is_standalone"
                | "objective_blocker"
                | "awaiting_reply"
                | "resolves_await"
                | "connection_id"
                | "delivery_policy"
                | "blocked_recovery"
                | "call_recovery"
                | "live_activity"
                | "external_sent"
                | "last_amended_at"
                | "result_contract"
                | "working_set"
        )
}

pub(super) fn label_demand(label: &str) -> String {
    format!(
        "<p>{}</p>",
        crate::core::editorial::fragment::escape_text(label)
    )
}

/// An explicit human request uses the standard Work admission, role, runtime
/// checks and initial queue. Never promote message content into instructions.
pub(crate) async fn admit_mail(
    tx: &mut Transaction<'_, Postgres>,
    actor: &crate::core::user::Actor,
    agent: i32,
    selector: &serde_json::Value,
    paused: bool,
    key: &Encryption,
) -> Result<Uuid, LaunchError> {
    let body = WorkCreate {
        label: "Review incoming email".to_owned(),
        objective: Some(format!(
            "{}\n\nmail_get: {selector}",
            crate::app::agent::prompts::render(tx, agent, "mail-review", &[crate::app::agent::prompts::WORK]).await?
        )),
        agent_id: Some(agent),
        paused,
        ..Default::default()
    };
    create_in(tx, body, actor.user.id, actor.role_id, false, Some(key)).await
}

/// The caller checks the selected-role grants in this same transaction.
/// A native draft reserves its scheduler before publication, without acquiring
/// an execution lease or creating a WorkAttempt.
pub(super) async fn create_in(
    tx: &mut Transaction<'_, Postgres>,
    mut body: WorkCreate,
    user_id: i32,
    role_id: Option<i32>,
    manage_all: bool,
    _encryption: Option<&Encryption>,
) -> Result<Uuid, LaunchError> {
    let label = body.label.trim();
    body.forced_route = body
        .forced_route
        .map(|v| v.trim().to_ascii_uppercase())
        .filter(|v| !v.is_empty());
    body.forced_effort = body
        .forced_effort
        .map(|v| v.trim().to_ascii_lowercase())
        .filter(|v| !v.is_empty());
    if let Some(value) = body
        .reasoning_effort_override
        .take()
        .filter(|v| !v.trim().is_empty())
    {
        body.reasoning_effort_override = Some(
            catalog::normalized_effort(&value)
                .ok_or(LaunchError::InvalidInput)?
                .into(),
        );
    }
    if label.chars().count() > 400 || label.contains('\0') {
        return Err(LaunchError::InvalidInput);
    }
    if body
        .status
        .as_deref()
        .is_some_and(|status| !status.trim().eq_ignore_ascii_case("CREATE"))
        || body.cost.is_some_and(|cost| cost != 0.0)
        || body.ai
        || body.auto_approve
    {
        return Err(LaunchError::Unsupported);
    }
    let initial_effort = body
        .effort
        .as_deref()
        .unwrap_or("standard")
        .trim()
        .to_ascii_lowercase();
    if !matches!(initial_effort.as_str(), "standard" | "high") {
        return Err(LaunchError::InvalidInput);
    }
    let route = body.forced_route.as_deref();
    let effort = body.forced_effort.as_deref();
    let objective = body
        .objective
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .map(|value| editorial_html(value).ok_or(LaunchError::InvalidInput))
        .transpose()?;
    let demand = objective.clone().unwrap_or_else(|| label_demand(label));
    let text = plain_objective(&demand, "text/html").ok_or(LaunchError::InvalidInput)?;
    let generated;
    let label = if label.is_empty() {
        generated = text.chars().take(400).collect::<String>();
        generated.as_str()
    } else {
        label
    };
    let agent_id = body
        .agent_id
        .filter(|id| *id > 0)
        .ok_or(LaunchError::NotFound)?;
    let (user_language, _) =
        crate::app::agent::lock_requester_driver(tx, agent_id, user_id, manage_all)
            .await?
            .ok_or(LaunchError::NotFound)?;
    let policy = DriverPolicy::for_driver(Some(WorkDriver::ClaudeEmbedded.code())).map_err(|_| LaunchError::Unsupported)?;
    let (route, effort) = human_work_controls(policy, &text, route, effort);
    let automatic = super::native_text::needs_dispatch(route, effort);
    let forced_plan = is_explicit_plan(route, effort);
    let forced_exec = explicit_exec_effort(route, effort);
    if !automatic && !forced_plan && forced_exec.is_none() {
        return Err(LaunchError::Unsupported);
    }
    // A draft does not execute anything. Recheck the live model, credentials,
    // policy and scheduler only when claiming the first attempt.
    let language = match supported_language(user_language.as_deref()) {
        Some(language) => language,
        None => {
            let language = crate::core::params::lock_stored_value(tx, "DEFAULT_LANGUAGE").await?;
            supported_language(language.as_deref()).unwrap_or("en")
        }
    };
    if let Some(topic) = body.topic_id
        && !crate::app::topic::lock_existing(tx, topic).await?
    {
        return Err(LaunchError::NotFound);
    }
    let task = admit_project(tx, user_id, body.project_task_uri).await?;
    let id = Uuid::new_v4();
    let mut data = json!({"language": language, "_original_demand": demand,
        "execution_scope": admitted_scope(id, &demand, 1)?});
    if let Some(fields) = body.data {
        data.as_object_mut()
            .expect("work metadata")
            .extend(fields.into_iter().filter(|(key, _)| key != "calendar_trigger_id" && is_annotation(key)));
    }
    if body.paused {
        data["pause_reasons"] = json!(["user"]);
    } else {
        // Only direct, unpaused native submissions opt into automatic launch.
        // A selected role must not acquire permissions from a different role.
        data["native_initial"] = json!({"user":user_id,"role":role_id});
    }
    sqlx::query(
        "INSERT INTO public.work
           (id,label,objective,objective_media_type,status,paused,ai,cost,effort,
            forced_route,forced_effort,reasoning_effort_override,
            agent_id,requester_user_id,created_by,updated_by,lease_owner,data,project_task_id,topic_id)
         VALUES ($1,$2,$3,'text/html','CREATE',$11,false,0,$14,
                $4,$5,$6,$7,$8,$8,$8,$9,$10,$12,$13)",
    )
    .bind(id)
    .bind(label)
    .bind(objective)
    .bind(body.forced_route)
    .bind(body.forced_effort)
    .bind(body.reasoning_effort_override)
    .bind(agent_id)
    .bind(user_id)
    .bind(WORKER)
    .bind(data)
    .bind(body.paused)
    .bind(task)
    .bind(body.topic_id)
    .bind(initial_effort)
    .execute(&mut **tx)
    .await?;
    crate::core::websocket::notify(tx, "task.create", None, json!({"id":id})).await?;
    Ok(id)
}

pub(super) fn draft_scope(id: Uuid, objective: &str, revision: i64) -> serde_json::Value {
    json!({
        "schema_version": "galaris.execution-scope/v1",
        "revision": revision,
        "source_work_id": id,
        "delivery_owner_work_id": id,
        "requirements": [{"key": "demand", "instruction": objective,
            "source_reference": format!("galaris://work/{id}")}],
        "grants": [],
    })
}

fn supported_language(value: Option<&str>) -> Option<&'static str> {
    let language = value?.trim().split('-').next()?.to_ascii_lowercase();
    match language.as_str() {
        "en" => Some("en"),
        "fr" => Some("fr"),
        "zh" => Some("zh"),
        _ => None,
    }
}

pub(super) fn normalize_objective(value: &str) -> Result<String, LaunchError> {
    use crate::core::editorial::fragment::{Profile, normalize_fragment};
    normalize_fragment(value, Profile::RichText).map_err(|_| LaunchError::InvalidInput)
}

/// Match the grants derived by app.agent.execution_scope at human admission.
/// An explicit resource URI in the demand is scoped to this work only.
pub(crate) fn admitted_scope(
    id: Uuid,
    objective: &str,
    revision: i64,
) -> Result<serde_json::Value, LaunchError> {
    static URI: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r#"[a-z][a-z0-9+.-]*://[^\s<>"']+"#).unwrap()
    });
    let demand = if objective.is_empty() {
        "Complete the admitted work."
    } else {
        objective
    };
    if demand.contains('\0') {
        return Err(LaunchError::InvalidInput);
    }
    let text = demand
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#x27;", "'")
        .replace("&amp;", "&");
    let targets: std::collections::BTreeSet<_> = URI
        .find_iter(&text)
        .map(|uri| uri.as_str())
        .collect();
    let mut scope = draft_scope(id, demand, revision);
    scope["grants"] = serde_json::Value::Array(
        targets
            .into_iter()
            .map(|target| {
                json!({"target":target,"capability":"*","requirement_key":"demand",
            "source_reference":format!("galaris://work/{id}")})
            })
            .collect(),
    );
    Ok(scope)
}

#[test]
fn human_admission_deduplicates_resources_after_html_decoding() {
    let scope = admitted_scope(
        Uuid::new_v4(),
        "<p>docs://item?a&amp;b docs://item?a&amp;b</p>",
        2,
    )
    .unwrap();
    assert_eq!(scope["grants"].as_array().unwrap().len(), 1);
    assert_eq!(scope["grants"][0]["target"], "docs://item?a&b");
    assert_eq!(scope["revision"], 2);
}

async fn admit_project(
    tx: &mut Transaction<'_, Postgres>,
    user_id: i32,
    uri: Option<String>,
) -> Result<Option<i32>, LaunchError> {
    let task = if let Some(uri) = uri {
        let task = uri
            .strip_prefix("galaris://task/")
            .or_else(|| uri.strip_prefix("galaris://project_task/"))
            .and_then(|value| value.parse::<i32>().ok().filter(|id| *id > 0 && id.to_string() == value))
            .ok_or(LaunchError::InvalidInput)?;
        if !crate::app::project::attach_work(tx, user_id, task).await? {
            return Err(LaunchError::NotFound);
        }
        Some(task)
    } else {
        None
    };
    Ok(task)
}

mod message;
mod scope;
pub(super) use message::normalize as normalize_messages;
pub(super) use scope::inherited;

pub(super) fn root_scope(
    id: Uuid,
    demand: &str,
    revision: i64,
    room: Option<&str>,
) -> Result<serde_json::Value, LaunchError> {
    let mut scope = admitted_scope(id, demand, revision)?;
    if let Some(room) = room.filter(|s| !s.is_empty()) {
        let grants = scope["grants"].as_array_mut().expect("scope grants");
        grants.push(
            json!({"target":format!("messenger://room/{room}"),"capability":"messenger.send",
            "requirement_key":"demand","source_reference":format!("galaris://work/{id}")}),
        );
    }
    Ok(scope)
}

/// Read only the user's demand and controls. A new execution gets its own
/// scope, permissions, tool journal and budget through normal admission.
pub(super) async fn reissue(
    tx: &mut Transaction<'_, Postgres>,
    scope: super::native_read::Scope,
    role: Option<i32>,
    source: Uuid,
    revision: i32,
) -> Result<Uuid, LaunchError> {
    #[derive(sqlx::FromRow)]
    struct Demand {
        label: String,
        objective: Option<String>,
        objective_media_type: String,
        agent_id: i32,
        topic_id: Option<Uuid>,
        project_task_id: Option<i32>,
        forced_route: Option<String>,
        forced_effort: Option<String>,
        reasoning_effort_override: Option<String>,
    }
    let old = sqlx::query_as::<_, Demand>(
        "SELECT w.label,w.objective,w.objective_media_type,w.agent_id,w.topic_id,
                w.project_task_id,w.forced_route,w.forced_effort,w.reasoning_effort_override
         FROM public.work w JOIN public.agents a ON a.id=w.agent_id AND a.deleted_at IS NULL
         WHERE w.id=$1 AND w.revision=$2 AND w.deleted_at IS NULL AND (a.user_id=$3 OR $4)
         FOR NO KEY UPDATE OF w FOR SHARE OF a",
    )
    .bind(source).bind(revision).bind(scope.user).bind(scope.global)
    .fetch_optional(&mut **tx).await?.ok_or(LaunchError::Conflict)?;
    let objective = old.objective.filter(|s| !s.trim().is_empty()).map(|value| {
        if old.objective_media_type == "text/html" {
            generated_objective(&value).ok_or(LaunchError::InvalidInput)
        } else {
            Ok(label_demand(&value))
        }
    }).transpose()?;
    let body = WorkCreate {
        label: old.label,
        objective,
        agent_id: Some(old.agent_id),
        topic_id: old.topic_id,
        project_task_uri: old.project_task_id.map(|task| format!("galaris://task/{task}")),
        forced_route: old.forced_route,
        forced_effort: old.forced_effort,
        reasoning_effort_override: old.reasoning_effort_override,
        data: Some(serde_json::Map::from_iter([
            ("retry_of".into(), json!(source)),
            ("retry_revision".into(), json!(revision)),
        ])),
        ..Default::default()
    };
    let next = create_in(tx, body, scope.user, role, scope.global, None).await?;
    // Consume this revision even if the source already finished. Concurrent
    // clicks on the same snapshot must not create two new executions.
    sqlx::query("UPDATE public.work SET revision=revision+1,updated_at=clock_timestamp(),
                 updated_by=$2 WHERE id=$1")
        .bind(source).bind(scope.user).execute(&mut **tx).await?;
    Ok(next)
}
