use super::super::{calendar, windows};
use super::*;
use crate::{app::document, core::editorial};

fn optional_number(value: &Value) -> Result<Option<i32>, InferenceError> {
    if value.is_null() {
        return Ok(None);
    }
    value
        .as_i64()
        .and_then(|n| i32::try_from(n).ok())
        .filter(|n| *n >= 0)
        .map(Some)
        .ok_or(INVALID)
}

pub(super) async fn apply(
    tx: &mut Tx<'_>,
    user: i32,
    global: bool,
    id: Uuid,
    change: Change,
    args: &Value,
) -> Result<(), InferenceError> {
    let row = commands::lock_target(tx, user, global, id)
        .await
        .map_err(storage)?
        .ok_or(DENIED)?;
    if !row.work_mode() || integer(&args["expected_revision"])? != row.revision {
        return Err(DENIED);
    }
    let mut title = None;
    let mut description = None;
    let mut content = None;
    let mut delay = None;
    let mut reminders = None;
    let mut enabled = row.schedule_enabled;
    let mut schedule = row.schedule.0;
    if change == Change::Tracking {
        content = Some(args["tracking_content"].as_str().ok_or(INVALID)?);
    } else {
        if (!args["agent_id"].is_null() && integer(&args["agent_id"])? != row.agent_id)
            || [
                "service_code",
                "referrer_user_id",
                "referrer_display_name",
                "account_email",
                "process_code",
            ]
            .iter()
            .any(|key| !args[*key].is_null())
        {
            return Err(INVALID);
        }
        if !args["title"].is_null() {
            title = Some(
                args["title"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| {
                        !s.is_empty()
                            && s.chars().count() <= 400
                            && !s.contains('\0')
                            && editorial::safe_text(s)
                    })
                    .ok_or(INVALID)?,
            );
        }
        if !args["description"].is_null() {
            description = Some(
                editorial::editorial_html(args["description"].as_str().ok_or(INVALID)?)
                    .filter(|v| editorial::safe_text(v))
                    .ok_or(INVALID)?,
            );
        }
        delay = optional_number(&args["cycle_delay_seconds"])?;
        reminders = optional_number(&args["referrer_max_reminders"])?;
        if !args["schedule_enabled"].is_null() {
            enabled = args["schedule_enabled"].as_bool().ok_or(INVALID)?;
        }
        if !args["schedule"].is_null() {
            schedule = serde_json::from_value(args["schedule"].clone()).map_err(|_| INVALID)?;
        }
        if !windows::valid(enabled, &schedule)
            || (title.is_none()
                && description.is_none()
                && delay.is_none()
                && reminders.is_none()
                && args["schedule"].is_null()
                && args["schedule_enabled"].is_null())
        {
            return Err(INVALID);
        }
        // A legacy cycle requires an agenda snapshot before renaming. Never
        // rewrite its history or move a calendar trigger to a different mode.
        if (title.is_some_and(|s|s!=row.title) || delay.is_some()) && sqlx::query_scalar::<_,bool>("SELECT (cycle_delay_seconds IS NULL AND $2) OR EXISTS(SELECT FROM public.goal_cycles WHERE goal_id=$1) FROM public.goals WHERE id=$1").bind(id).bind(delay.is_some()).fetch_one(&mut **tx).await.map_err(storage)? {return Err(DENIED)}
    }
    if title.is_some() || content.is_some() {
        document::update_goal_tracking_as(
            tx,
            user,
            global,
            row.agent_id,
            id,
            row.tracking_document_id,
            title,
            content,
        )
        .await
        .map_err(rejected)?;
    }
    sqlx::query("UPDATE public.goals SET title=coalesce($2,title),description=coalesce($3,description),
    cycle_delay_seconds=coalesce($4,cycle_delay_seconds),
    next_cycle_at=CASE WHEN $4::integer IS NOT NULL AND cycle_delay_seconds IS DISTINCT FROM $4 AND status='ACTIVE' THEN statement_timestamp() ELSE next_cycle_at END,
    referrer_max_reminders=coalesce($5,referrer_max_reminders),schedule_enabled=$6,schedule=$7,
    revision=revision+1,updated_by=$8,updated_at=clock_timestamp() WHERE id=$1")
    .bind(id).bind(title).bind(description).bind(delay).bind(reminders).bind(enabled).bind(sqlx::types::Json(schedule)).bind(user)
    .execute(&mut **tx).await.map_err(storage)?;
    calendar::sync_plan(tx, id, row.status == "ACTIVE")
        .await
        .map_err(storage)?;
    crate::app::memory::stage_goal_projections(tx, &[id])
        .await
        .map_err(storage)?;
    Ok(())
}
