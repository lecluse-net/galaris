//! Authenticated creation for native text WorkItems.

use serde::Deserialize;
use serde_json::json;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use crate::{
    app::agent::policy::{
        DispatchSelection, DriverPolicy, Effort, Route, WorkConstraints, work_dispatch,
    },
    core::params::crypto::Encryption,
};

use super::{
    inference::WorkDriver,
    native_plan::reserve::has_text_result_contract,
    native_text::{
        LaunchError, WORKER, catalog, explicit_exec_effort, is_explicit_plan, plain_objective,
        scheduler_limits,
    },
};

mod editorial;

pub(super) fn editorial_html(value: &str) -> Option<String> {
    editorial::editorial_html(value)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct WorkCreate {
    label: String,
    objective: String,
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

/// The caller checks the selected-role grants in this same transaction.
/// A native draft reserves its scheduler before publication, without acquiring
/// an execution lease or creating a WorkAttempt.
pub(super) async fn create_in(
    tx: &mut Transaction<'_, Postgres>,
    body: WorkCreate,
    user_id: i32,
    manage_all: bool,
    encryption: Option<&Encryption>,
) -> Result<Uuid, LaunchError> {
    let label = body.label.trim();
    if label.is_empty()
        || label.chars().count() > 400
        || label.contains('\0')
        || body.objective.trim().is_empty()
        || body
            .reasoning_effort_override
            .as_deref()
            .is_some_and(|effort| catalog::normalized_effort(effort) != Some(effort))
    {
        return Err(LaunchError::InvalidInput);
    }
    if body
        .status
        .as_deref()
        .is_some_and(|status| status != "CREATE")
        || body
            .effort
            .as_deref()
            .is_some_and(|effort| effort != "standard")
        || body.cost.is_some_and(|cost| cost != 0.0)
        || body.ai
        || body.auto_approve
    {
        return Err(LaunchError::Unsupported);
    }
    let route = body.forced_route.as_deref();
    let effort = body.forced_effort.as_deref();
    let automatic = route.is_none() && effort.is_none();
    let forced_plan = is_explicit_plan(route, effort);
    let forced_exec = explicit_exec_effort(route, effort);
    if !automatic && !forced_plan && forced_exec.is_none() {
        return Err(LaunchError::Unsupported);
    }
    let objective = editorial_html(&body.objective)
        .filter(|html| html.chars().count() <= 100_000)
        .ok_or(LaunchError::Unsupported)?;
    if forced_plan && !has_text_result_contract(&objective) {
        return Err(LaunchError::Unsupported);
    }
    let text = plain_objective(&objective, "text/html").ok_or(LaunchError::Unsupported)?;
    let agent_id = body
        .agent_id
        .filter(|id| *id > 0)
        .ok_or(LaunchError::NotFound)?;
    let user_language = sqlx::query_scalar::<_, Option<String>>(
        "SELECT u.language FROM public.agents a
         JOIN public.users u ON u.id=$2 AND u.is_active
         WHERE a.id=$1 AND a.deleted_at IS NULL AND (a.user_id=$2 OR $3)
         FOR SHARE OF a,u",
    )
    .bind(agent_id)
    .bind(user_id)
    .bind(manage_all)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(LaunchError::NotFound)?;
    // Fail before insertion if this agent cannot execute the supported subset.
    // The regular launch validates the live configuration again.
    let target = catalog::resolve_execution(
        tx,
        agent_id,
        user_id,
        forced_exec.unwrap_or(Effort::Standard),
        body.reasoning_effort_override
            .as_deref()
            .filter(|_| !forced_plan),
        encryption,
    )
    .await?;
    if automatic || forced_plan {
        if target.driver != WorkDriver::Internal {
            return Err(LaunchError::Unsupported);
        }
        let policy = DriverPolicy::for_driver(Some(target.driver.code()))
            .map_err(|_| LaunchError::Unsupported)?;
        match work_dispatch(
            policy,
            WorkConstraints {
                forced_route: route,
                forced_effort: effort,
                current_message: &text,
                ..WorkConstraints::default()
            },
        ) {
            Ok(DispatchSelection::Infer(_)) if automatic => {
                catalog::resolve_dispatch(tx, agent_id, user_id, encryption).await?;
            }
            Ok(DispatchSelection::Deterministic { decision, .. })
                if forced_plan
                    && decision.choice.route == Route::Plan
                    && decision.choice.effort == Effort::High =>
            {
                catalog::resolve_planner(
                    tx,
                    agent_id,
                    user_id,
                    body.reasoning_effort_override.as_deref(),
                    encryption,
                )
                .await?;
            }
            _ => return Err(LaunchError::Unsupported),
        }
    }
    scheduler_limits(tx).await?;
    let language = match supported_language(user_language.as_deref()) {
        Some(language) => language,
        None => {
            let default = sqlx::query_scalar::<_, Option<String>>(
                "SELECT value FROM public.params WHERE name='DEFAULT_LANGUAGE' FOR SHARE",
            )
            .fetch_optional(&mut **tx)
            .await?
            .flatten();
            supported_language(default.as_deref()).unwrap_or("en")
        }
    };
    let id = Uuid::new_v4();
    let mut data = json!({"language": language, "_original_demand": objective,
        "execution_scope": draft_scope(id, &objective, 1)});
    if body.paused {
        data["pause_reasons"] = json!(["user"]);
    }
    sqlx::query(
        "INSERT INTO public.work
           (id,label,objective,objective_media_type,status,paused,ai,cost,effort,
            forced_route,forced_effort,reasoning_effort_override,
            agent_id,requester_user_id,created_by,updated_by,lease_owner,data)
         VALUES ($1,$2,$3,'text/html','CREATE',$11,false,0,'standard',
                $4,$5,$6,$7,$8,$8,$8,$9,$10)",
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
    .execute(&mut **tx)
    .await?;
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
