//! Initial weekly self-learning Goal, its first schedule and tracking reference.
//!
//! This is creation only. Goal workers still own passage materialization, task
//! admission and all other effects of running the retrospective.

use std::{future::Future, pin::Pin};

use galaris_database::{Error, PgConnection, Row, query, query_scalar};
use galaris_i18n::{default_language, t};

pub type CreateTracking =
    for<'a> fn(
        &'a mut PgConnection,
        &'a str,
        i32,
        &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<String, Error>> + Send + 'a>>;

/// Identity of the private initial Goal, for the existing creation observer
/// to enqueue its source refresh without building another Goal projection.
pub async fn initial_identity(
    connection: &mut PgConnection,
    agent_id: i32,
) -> Result<Option<String>, Error> {
    query_scalar(
        "SELECT id::text FROM public.goals
         WHERE agent_id=$1 AND is_weekly_retrospective AND deleted_at IS NULL",
    )
    .bind(agent_id)
    .fetch_optional(connection)
    .await
}

/// Stage the initial Goal in the new Agent's transaction. Serialize with the
/// Python initializer on the Agent row, then check whether a live Goal already
/// exists without changing its identity, content, schedule or paused state.
pub async fn initialize(
    connection: &mut PgConnection,
    agent_id: i32,
    create_tracking: CreateTracking,
) -> Result<(), String> {
    let owner = query_scalar::<_, i32>(
        "SELECT id FROM public.agents WHERE id = $1 AND deleted_at IS NULL FOR UPDATE",
    )
    .bind(agent_id)
    .fetch_optional(&mut *connection)
    .await
    .map_err(|error| diagnostic("lock initial retrospective owner", &error))?;
    if owner.is_none() {
        return Ok(());
    }
    let present: bool = query_scalar(
        "SELECT EXISTS (SELECT 1 FROM public.goals
          WHERE agent_id = $1 AND is_weekly_retrospective AND deleted_at IS NULL)",
    )
    .bind(agent_id)
    .fetch_one(&mut *connection)
    .await
    .map_err(|error| diagnostic("check for existing retrospective", &error))?;
    if present {
        return Ok(());
    }

    let initial = query(
        "SELECT pg_catalog.gen_random_uuid()::text AS goal,
                to_char(clock_timestamp() AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') AS reference",
    )
    .fetch_one(&mut *connection)
    .await
    .map_err(|error| diagnostic("resolve initial retrospective identity and time", &error))?;
    let goal: &str = initial.try_get("goal").map_err(decode_initial)?;
    let reference: &str = initial.try_get("reference").map_err(decode_initial)?;
    let setting = galaris_params::instance_default_language(connection)
        .await
        .map_err(|error| diagnostic("resolve initial retrospective language", &error))?;
    let language = default_language(setting.as_deref());
    let title = t("goal_retrospective.title", language, language);
    let description = format!(
        "<p>{}</p>",
        t("goal_retrospective.description", language, language)
    );
    let tracking = create_tracking(connection, goal, agent_id, title)
        .await
        .map_err(|error| diagnostic("create initial retrospective tracking document", &error))?;
    let zone = std::env::var("TZ").unwrap_or_default();
    query(INITIAL_PLAN)
        .bind(agent_id)
        .bind(reference)
        .bind(zone.trim())
        .bind(goal)
        .bind(title)
        .bind(description)
        .bind(tracking)
        .execute(connection)
        .await
        .map_err(|error| diagnostic("create initial retrospective Goal and schedule", &error))?;
    Ok(())
}

// Use the explicit application timezone and wall clock, never the database
// session timezone. Python's divmod(agent_id % 35, 7) spreads anchors across
// weekdays and 09:00–15:00. Prefer the earlier instant for repeated wall times
// (fold 0); for a skipped time PostgreSQL uses the pre-change offset as Python
// does when serializing the new schedule. The plan stores the actual UTC instant.
const INITIAL_PLAN: &str = "
    WITH setting AS (
        SELECT coalesce((SELECT name FROM pg_catalog.pg_timezone_names WHERE name = $3), 'UTC') AS zone,
               $2::text::timestamptz AS reference
    ), wall AS (
        SELECT setting.*, reference AT TIME ZONE zone AS local_now FROM setting
    ), week AS (
        SELECT wall.*,
               date_trunc('day', local_now) + make_interval(
                   days => (($1::integer % 35 / 7) - extract(isodow FROM local_now)::integer + 8) % 7,
                   hours => 9 + ($1::integer % 7)) AS local_week
        FROM wall
    ), anchor AS (
        SELECT zone, reference, local_week + CASE WHEN local_week <= local_now
                   THEN interval '7 days' ELSE interval '0 days' END AS local_start
        FROM week
    ), instants AS (
        SELECT anchor.*, local_start AT TIME ZONE zone AS standard,
               ((local_start - interval '1 day') AT TIME ZONE zone) + interval '24 hours' AS earlier
        FROM anchor
    ), interpreted AS (
        SELECT instants.*, CASE WHEN earlier < standard AND earlier AT TIME ZONE zone = local_start
                   THEN earlier ELSE standard END AS scheduled
        FROM instants
    ), offset_seconds AS (
        SELECT interpreted.*, extract(epoch FROM local_start - (scheduled AT TIME ZONE 'UTC'))::integer AS shift
        FROM interpreted
    ), configuration AS (
        SELECT reference, scheduled, jsonb_build_object(
            'start_at', to_char(local_start, 'YYYY-MM-DD\"T\"HH24:MI:SS') || CASE WHEN shift = 0 THEN 'Z'
                     ELSE (CASE WHEN shift < 0 THEN '-' ELSE '+' END)
                       || lpad((abs(shift) / 3600)::text, 2, '0') || ':'
                       || lpad((abs(shift) % 3600 / 60)::text, 2, '0') END,
            'timezone', zone, 'frequency', 'WEEKLY', 'interval', 1, 'max_lateness_minutes', 1440) AS recurrence
        FROM offset_seconds
    ), goal AS (
        INSERT INTO public.goals (id, agent_id, title, description, tracking_document_id,
            is_weekly_retrospective, cycle_delay_seconds, recurrence, referrer_max_reminders)
        SELECT $4::text::uuid, $1, $5, $6, $7::text::uuid, true, NULL, recurrence, 0
        FROM configuration RETURNING id, title, recurrence
    )
    INSERT INTO public.goal_calendar_plans (id, goal_id, title, config, valid_from, next_at)
    SELECT pg_catalog.gen_random_uuid(), goal.id, goal.title, goal.recurrence, reference, scheduled
    FROM goal CROSS JOIN configuration";

fn decode_initial(error: Error) -> String {
    diagnostic("decode initial retrospective identity and time", &error)
}

fn diagnostic(stage: &str, error: &Error) -> String {
    match error.as_database_error() {
        Some(postgres) => format!(
            "{stage}: SQLSTATE {}",
            postgres.code().as_deref().unwrap_or("unknown")
        ),
        None => format!("{stage}: PostgreSQL operation failed"),
    }
}
