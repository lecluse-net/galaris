//! Goal detail projection for one authorized human on one PostgreSQL snapshot.

use galaris_database::{Error, PgConnection, Row, query};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub const READ_PRIVILEGES: &[&str] = &["GOAL_ACCESS", "GOAL_EDIT"];

pub struct Detail {
    id: String,
    tracking_id: String,
    fields: Value,
}

impl Detail {
    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn tracking_id(&self) -> &str {
        &self.tracking_id
    }

    pub fn with_tracking(mut self, body: String) -> Value {
        self.fields["tracking_content"] = Value::String(body);
        self.fields
    }
}

/// A retired, missing, or out-of-scope Goal has the same result. Team access
/// to the Agent catalogue is not a management grant. The referenced Agent is
/// independently scoped, and category ownership never follows global Agent authority.
pub async fn read(
    connection: &mut PgConnection,
    id: &str,
    user_id: i32,
    effective_codes: &[String],
) -> Result<Option<Detail>, Error> {
    let rows = read_many(connection, &[id.to_owned()], user_id, effective_codes).await?;
    Ok(rows.into_iter().next())
}

/// Project the same public fields for a bounded page, without performing one
/// authorization, settings lookup or scheduling query per Goal.
pub async fn read_many(
    connection: &mut PgConnection,
    ids: &[String],
    user_id: i32,
    effective_codes: &[String],
) -> Result<Vec<Detail>, Error> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let global_manager = effective_codes
        .iter()
        .any(|code| code == "AGENT_MANAGE_ALL");
    let rows = query(DETAIL)
        .bind(ids)
        .bind(user_id)
        .bind(global_manager)
        .fetch_all(&mut *connection)
        .await?;
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let global = galaris_params::goal_runtime_settings(connection)
        .await?
        .and_then(|raw| serde_json::from_str::<Policy>(&raw).ok())
        .and_then(Policy::validated)
        .unwrap_or_default();
    let mut details = Vec::with_capacity(rows.len());
    let mut scheduled = Vec::new();
    for (position, row) in rows.into_iter().enumerate() {
        let fields: &str = row.try_get("fields")?;
        let mut fields: Value = serde_json::from_str(fields).map_err(invalid_projection)?;
        let schedule: &str = row.try_get("schedule")?;
        let windows = Schedule {
            schedule_enabled: row.try_get("schedule_enabled")?,
            schedule: serde_json::from_str(schedule).map_err(invalid_projection)?,
        }
        .validated()
        .ok_or_else(|| Error::Protocol("invalid Goal detail schedule".into()))?;
        fields["schedule"] = json!(&windows.schedule);

        let next_at: Option<&str> = row.try_get("next_at")?;
        let manual_at: Option<&str> = row.try_get("manual_at")?;
        let self_learning: bool = row.try_get("is_weekly_retrospective")?;
        fields["next_cycle_at"] = if global.is_paused(self_learning) {
            Value::Null
        } else if let Some(manual) = manual_at {
            json!(utc(manual))
        } else if let Some(next) = next_at {
            if global.schedule_enabled || windows.schedule_enabled {
                scheduled
                    .push(json!({"position": position, "reference": next, "schedule": windows}));
                Value::Null
            } else {
                json!(utc(next))
            }
        } else {
            Value::Null
        };
        if let Some(recurrence) = fields["recurrence"].as_object_mut() {
            // Pydantic emits the existing defaults for historical recurrence rows
            // and serializes the UTC offset as Z without changing the local anchor.
            recurrence.entry("frequency").or_insert(json!("DAILY"));
            recurrence.entry("interval").or_insert(json!(1));
            recurrence
                .entry("max_lateness_minutes")
                .or_insert(json!(60));
            if let Some(Value::String(clock)) = recurrence.get_mut("start_at")
                && let Some(local) = clock.strip_suffix("+00:00")
            {
                *clock = format!("{local}Z");
            }
        }
        details.push(Detail {
            id: row.try_get("id")?,
            tracking_id: row.try_get("tracking_id")?,
            fields,
        });
    }
    if !scheduled.is_empty() {
        let timezone = std::env::var("TZ").unwrap_or_default();
        let configuration =
            json!({"schedule_enabled": global.schedule_enabled, "schedule": global.schedule});
        for row in query(PROJECTED_NEXT)
            .bind(json!(scheduled).to_string())
            .bind(timezone.trim())
            .bind(configuration.to_string())
            .fetch_all(connection)
            .await?
        {
            let position: i32 = row.try_get("position")?;
            let next: Option<&str> = row.try_get("next_at")?;
            let detail = details
                .get_mut(position as usize)
                .ok_or_else(|| Error::Protocol("invalid Goal schedule result position".into()))?;
            detail.fields["next_cycle_at"] = json!(next.map(utc));
        }
    }
    Ok(details)
}

fn invalid_projection(_: serde_json::Error) -> Error {
    Error::Protocol("invalid Goal detail projection".into())
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Policy {
    globally_paused: bool,
    goals_paused: Option<bool>,
    self_learning_paused: Option<bool>,
    schedule_enabled: bool,
    schedule: Vec<Window>,
}

impl Policy {
    fn validated(mut self) -> Option<Self> {
        self.schedule = Schedule {
            schedule_enabled: self.schedule_enabled,
            schedule: self.schedule,
        }
        .validated()?
        .schedule;
        Some(self)
    }

    fn is_paused(&self, self_learning: bool) -> bool {
        if self_learning {
            self.self_learning_paused
        } else {
            self.goals_paused
        }
        .unwrap_or(self.globally_paused)
    }
}

#[derive(Serialize)]
struct Schedule {
    schedule_enabled: bool,
    schedule: Vec<Window>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Window {
    weekdays: Vec<u8>,
    start_time: String,
    end_time: String,
}

impl Schedule {
    fn validated(mut self) -> Option<Self> {
        if self.schedule.len() > 50 || (self.schedule_enabled && self.schedule.is_empty()) {
            return None;
        }
        for window in &mut self.schedule {
            if window.weekdays.is_empty()
                || window.weekdays.len() > 7
                || window.weekdays.iter().any(|&day| day > 6)
                || !valid_clock(&window.start_time)
                || !valid_clock(&window.end_time)
                || window.start_time == window.end_time
            {
                return None;
            }
            window.weekdays.sort_unstable();
            window.weekdays.dedup();
        }
        Some(self)
    }
}

fn valid_clock(clock: &str) -> bool {
    let bytes = clock.as_bytes();
    matches!(bytes, [a, b, b':', c, d] if a.is_ascii_digit() && b.is_ascii_digit()
        && c.is_ascii_digit() && d.is_ascii_digit() && (*a - b'0') * 10 + (*b - b'0') < 24 && *c < b'6')
}

fn utc(value: &str) -> String {
    value
        .strip_suffix(".000000Z")
        .map(|second| format!("{second}Z"))
        .unwrap_or_else(|| value.to_owned())
}

// Match the Python clock: weekly windows start on local dates and may close
// the next day, boundaries are half-open, a repeated local time uses fold 0,
// and the fifteen-day horizon also covers a missed spring opening.
const PROJECTED_NEXT: &str = r#"
    WITH timezone AS MATERIALIZED (
        SELECT coalesce((SELECT name FROM pg_catalog.pg_timezone_names WHERE name = $2), 'UTC') AS zone
    )
    SELECT input.position, projection.next_at
      FROM jsonb_to_recordset($1::text::jsonb) AS input(position int, reference text, schedule jsonb)
      CROSS JOIN timezone
      CROSS JOIN LATERAL (
    WITH reference AS (
        SELECT greatest(input.reference::timestamptz, statement_timestamp()) AS reference_at, timezone.zone
    ), clock AS (
        SELECT reference_at, zone, (reference_at AT TIME ZONE zone)::date AS local_today FROM reference
    ), policy AS (
        SELECT 0 AS kind, $3::text::jsonb AS config
        UNION ALL SELECT 1, input.schedule
    ), wall AS (
        SELECT kind, reference_at, zone, local_today + day_offset + (entry->>'start_time')::time AS opens,
               local_today + day_offset + ((entry->>'end_time') <= (entry->>'start_time'))::int
                    + (entry->>'end_time')::time AS closes
        FROM policy CROSS JOIN clock CROSS JOIN generate_series(-1, 14) AS days(day_offset)
        CROSS JOIN LATERAL jsonb_array_elements(config->'schedule') AS slot(entry)
        WHERE (config->>'schedule_enabled')::boolean
          AND entry->'weekdays' @> to_jsonb(ARRAY[extract(isodow FROM local_today + day_offset)::int - 1])
        UNION ALL
        SELECT kind, reference_at, zone, reference_at AT TIME ZONE zone, (local_today + 15)::timestamp
        FROM policy CROSS JOIN clock WHERE NOT (config->>'schedule_enabled')::boolean
    ), candidates AS (
        SELECT *, opens AT TIME ZONE zone AS standard_open, closes AT TIME ZONE zone AS standard_close,
               ((opens - interval '1 day') AT TIME ZONE zone) + interval '24 hours' AS candidate_open,
               ((closes - interval '1 day') AT TIME ZONE zone) + interval '24 hours' AS candidate_close
        FROM wall
    ), intervals AS (
        SELECT kind, greatest(reference_at, CASE WHEN candidate_open < standard_open AND candidate_open AT TIME ZONE zone = opens
               THEN candidate_open ELSE standard_open END) AS starts,
               CASE WHEN candidate_close < standard_close AND candidate_close AT TIME ZONE zone = closes
               THEN candidate_close ELSE standard_close END AS ends
        FROM candidates
    )
    SELECT to_char(min(greatest(common.starts, own.starts)) AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US"Z"') AS next_at
    FROM intervals AS common JOIN intervals AS own ON common.kind = 0 AND own.kind = 1
    WHERE greatest(common.starts, own.starts) < least(common.ends, own.ends)
    ) AS projection
"#;

const DETAIL: &str = r#"
    WITH visible AS MATERIALIZED (
        SELECT goal.*, agent.first_name, agent.last_name, agent.code AS agent_code,
               referrer.first_name AS referrer_first, referrer.last_name AS referrer_last,
               referrer.code AS referrer_code,
               category.id AS visible_category, parent.title AS parent_title
        FROM public.goals AS goal
        LEFT JOIN public.agents AS agent ON agent.id = goal.agent_id AND agent.deleted_at IS NULL
        LEFT JOIN public.agents AS referrer ON referrer.id = goal.referrer_agent_id AND referrer.deleted_at IS NULL
        LEFT JOIN public.goal_categories AS category ON category.id = goal.category_id
            AND category.deleted_at IS NULL AND category.created_by = $2
        LEFT JOIN public.goals AS parent ON parent.id = goal.parent_goal_id AND parent.deleted_at IS NULL
        WHERE goal.id = ANY($1::text[]::uuid[]) AND goal.deleted_at IS NULL
            AND ($3 OR (agent.user_id = $2 AND (goal.referrer_type IS DISTINCT FROM 'AGENT' OR referrer.user_id = $2)))
    )
    SELECT goal.id::text, goal.tracking_document_id::text AS tracking_id, goal.schedule::text, goal.schedule_enabled,
           goal.is_weekly_retrospective,
           to_char(goal.next_cycle_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US"Z"') AS next_at,
           to_char(goal.manual_run_requested_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US"Z"') AS manual_at,
           (jsonb_build_object(
               'id', goal.id, 'revision', goal.revision, 'title', goal.title, 'category_id', goal.visible_category,
               'memory_item_id', goal.memory_item_id, 'is_weekly_retrospective', goal.is_weekly_retrospective,
               'tracking_document_id', goal.tracking_document_id, 'description', goal.description,
               'content_media_type', 'text/html', 'content_profile', 'rich-text', 'content_profile_version', 1,
               'agent_id', goal.agent_id, 'process_definition_id', goal.process_definition_id,
               'requester_user_id', goal.requester_user_id,
               'agent_name', CASE WHEN goal.agent_code IS NULL THEN 'Agent #' || goal.agent_id
                   ELSE btrim(concat_ws(' ', nullif(goal.first_name, ''), nullif(goal.last_name, ''))) END,
               'agent_code', coalesce(goal.agent_code, ''),
               'referrer', CASE WHEN goal.referrer_type = 'AGENT' AND goal.referrer_agent_id IS NOT NULL THEN
                   jsonb_build_object('type', 'AGENT', 'display_name', CASE WHEN goal.referrer_code IS NOT NULL THEN
                      btrim(concat_ws(' ', nullif(goal.referrer_first, ''), nullif(goal.referrer_last, '')))
                      ELSE coalesce(nullif(goal.referrer_display_name, ''), 'Agent #' || goal.referrer_agent_id) END,
                      'agent_id', goal.referrer_agent_id, 'agent_code', goal.referrer_code, 'connection_id', NULL,
                      'user_id', NULL, 'platform', NULL)
                   WHEN goal.referrer_type = 'MESSENGER' AND nullif(goal.referrer_user_id, '') IS NOT NULL THEN
                   jsonb_build_object('type', 'MESSENGER', 'display_name', coalesce(nullif(goal.referrer_display_name, ''), goal.referrer_user_id),
                       'agent_id', NULL, 'agent_code', NULL, 'connection_id', goal.referrer_connection_id,
                       'user_id', goal.referrer_user_id, 'platform', goal.referrer_platform)
                   ELSE NULL END,
               'cycle_delay_seconds', goal.cycle_delay_seconds, 'recurrence', goal.recurrence,
               'schedule_enabled', goal.schedule_enabled, 'parent_goal_id', goal.parent_goal_id,
               'parent_title', goal.parent_title, 'children_count', (SELECT count(*) FROM public.goals child
                   WHERE child.parent_goal_id = goal.id AND child.deleted_at IS NULL),
               'referrer_max_reminders', goal.referrer_max_reminders, 'status', goal.status,
               'pause_reason', goal.pause_reason, 'last_error', goal.last_error
           ) || jsonb_build_object(
               'cycle_count', totals.cycle_count,
               'task_cost', totals.task_cost, 'evaluation_cost', totals.evaluation_cost,
               'total_cost', totals.task_cost + totals.evaluation_cost,
               'current_task_id', CASE WHEN latest.verdict IS NULL THEN latest.task_id END,
               'current_process_run_reference', CASE WHEN latest.verdict IS NULL THEN latest.process_run_reference END,
               'last_verdict', latest.verdict,
               'last_task_finished_at', replace(to_char(totals.task_end AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US"Z"'), '.000000Z', 'Z'),
               'last_cycle_finished_at', replace(to_char(totals.cycle_end AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US"Z"'), '.000000Z', 'Z'),
               'created_at', replace(to_char(goal.created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US"Z"'), '.000000Z', 'Z'),
               'updated_at', replace(to_char(goal.updated_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US"Z"'), '.000000Z', 'Z'),
               'completed_at', replace(to_char(goal.completed_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US"Z"'), '.000000Z', 'Z'),
               'created_by', goal.created_by, 'updated_by', goal.updated_by
           ))::text AS fields
    FROM visible AS goal
    CROSS JOIN LATERAL (
        SELECT count(*) AS cycle_count,
               coalesce(sum(CASE WHEN cycle.task_finished_at IS NULL THEN coalesce(task.cost, cycle.task_cost, 0.0)
                   ELSE cycle.task_cost END), 0.0) AS task_cost,
               coalesce(sum(cycle.judge_cost), 0.0) AS evaluation_cost,
               max(cycle.task_finished_at) AS task_end,
               max(coalesce(cycle.process_finished_at, cycle.task_finished_at)) AS cycle_end
        FROM public.goal_cycles AS cycle
        LEFT JOIN public.tasks AS task ON task.id = cycle.task_id AND task.deleted_at IS NULL
        WHERE cycle.goal_id = goal.id
    ) totals
    LEFT JOIN LATERAL (
        SELECT task_id, process_run_reference, verdict
        FROM public.goal_cycles WHERE goal_id = goal.id ORDER BY sequence DESC LIMIT 1
    ) latest ON true
"#;
