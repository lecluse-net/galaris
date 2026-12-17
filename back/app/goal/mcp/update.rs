//! Translate approved tool arguments into the same revision-checked edit as HTTP.
use super::*;

pub(super) async fn apply(
    tx: &mut Tx<'_>,
    id: Uuid,
    change: Change,
    args: &Value,
    state: &Value,
    process: Option<commands::ScheduledProcess>,
) -> Result<(), InferenceError> {
    let user = integer(&state["operator"])?;
    let global = state["global"] == true;
    let row = commands::lock_target(tx, user, global, id)
        .await
        .map_err(storage)?
        .ok_or(DENIED)?;
    if !row.managed_mode()
        || row.agent_id != integer(&state["agent"])?
        || integer(&args["expected_revision"])? != row.revision
    {
        return Err(DENIED);
    }
    let mut patch = json!({"expected_revision":row.revision});
    if change == Change::Tracking {
        patch["tracking_content"] = json!(args["tracking_content"].as_str().ok_or(INVALID)?);
    } else {
        // MCP null defaults mean "unchanged". Never copy human-only fields.
        let mut changed = process.is_some() || args["clear_process"] == true;
        if changed {
            patch["process_definition_id"] = json!(process.as_ref().map(|p| p.definition()));
        }
        if let Some(owner) = state.get("owner") {
            patch["agent_id"] = json!(integer(owner)?);
            changed = true;
        }
        if !state["connection"].is_null() {
            patch["referrer"] = referrer(args, integer(&state["connection"])?)?;
            changed = true;
        }
        for key in [
            "title",
            "description",
            "cycle_delay_seconds",
            "referrer_max_reminders",
            "schedule_enabled",
            "schedule",
        ] {
            if !args[key].is_null() {
                patch[key] = args[key].clone();
                changed = true;
            }
        }
        if !changed {
            return Err(INVALID);
        }
    }
    let operator = manual_run::Operator {
        user,
        role: None,
        auth_version: None,
    };
    commands::update_shared(tx, operator, global, id, patch, true, process)
        .await
        .map(|_| ())
        .map_err(|error| {
            if error.status() == axum::http::StatusCode::UNPROCESSABLE_ENTITY {
                INVALID
            } else {
                rejected(error)
            }
        })
}
