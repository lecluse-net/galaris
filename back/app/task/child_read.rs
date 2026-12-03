//! Read the direct children visible in the Task panel's live human scope.

use galaris_database::{Error, PgConnection, PgRow, Row, query, query_scalar};
use serde::Serialize;
use serde_json::Value;

use crate::recent_read::{PUBLIC_FIELDS, can_manage_all, outcome, project_row};

#[derive(Serialize)]
#[serde(untagged)]
pub enum Children {
    Summary(Vec<ChildSummary>),
    Full(Vec<Value>),
}

#[derive(Serialize)]
pub struct ChildSummary {
    id: String,
    revision: i32,
    label: String,
    objective: Option<String>,
    status: String,
    paused: bool,
    cost: f64,
    updated_at: Option<String>,
    data: Value,
    outcome: String,
}

impl ChildSummary {
    fn from_row(row: PgRow) -> Result<Self, Error> {
        let data = serde_json::from_str::<Value>(row.try_get("data")?)
            .map_err(|_| Error::Protocol("invalid Task child summary metadata".into()))?;
        let status: String = row.try_get("status")?;
        Ok(Self {
            id: row.try_get("id")?,
            revision: row.try_get("revision")?,
            label: row.try_get("label")?,
            objective: row.try_get("objective")?,
            paused: row.try_get("paused")?,
            cost: row.try_get("cost")?,
            updated_at: row.try_get("updated_at")?,
            outcome: outcome(&status, &data).to_owned(),
            status,
            data,
        })
    }
}

// Global managers read existing tasks of historical Agents. Non-global
// managers see only tasks of Agents they still own and that are not archived.
// Unassigned tasks are outside both scopes.
const SCOPE: &str = "task.deleted_at IS NULL AND task.agent_id IS NOT NULL
    AND ($3 OR EXISTS (
        SELECT 1 FROM public.agents AS manager
        WHERE manager.id = task.agent_id AND manager.user_id = $2 AND manager.deleted_at IS NULL
    ))";

// This is an allowlist, not a redacted copy of Task.data. Never transfer an
// execution result, checkpoint or transcript into SQLx on this branch.
const SUMMARY_FIELDS: &str = r#"
    task.id::text AS id, task.revision, task.label, task.objective, task.status::text AS status,
    task.paused, task.cost, replace(to_char(task.updated_at AT TIME ZONE 'UTC',
        'YYYY-MM-DD"T"HH24:MI:SS.US"Z"'), '.000000Z', 'Z') AS updated_at,
    jsonb_build_object(
        'plan_step', task.data->'plan_step', 'pause_reasons', task.data->'pause_reasons',
        'awaiting_reply', task.data->'awaiting_reply', 'resolves_await', task.data->'resolves_await',
        'plan_skipped', task.data->'plan_skipped', 'objective_blocker', task.data->'objective_blocker'
    )::text AS data
"#;

/// Resolve the parent and project children on the caller's authorized snapshot.
/// An unreadable or missing parent differs from an empty collection.
pub async fn read(
    connection: &mut PgConnection,
    actor: i32,
    effective_codes: &[String],
    id: &str,
    summary: bool,
) -> Result<Option<Children>, Error> {
    let global = can_manage_all(effective_codes);
    let parent = format!(
        "SELECT EXISTS(SELECT 1 FROM public.tasks AS task
        WHERE task.id = $1::text::uuid AND {SCOPE})"
    );
    let visible: bool = query_scalar(&parent)
        .bind(id)
        .bind(actor)
        .bind(global)
        .fetch_one(&mut *connection)
        .await?;
    if !visible {
        return Ok(None);
    }

    let fields = if summary {
        SUMMARY_FIELDS
    } else {
        PUBLIC_FIELDS
    };
    let children = format!(
        "SELECT {fields} FROM public.tasks AS task
        WHERE task.parent_id = $1::text::uuid AND {SCOPE}
        ORDER BY task.created_at ASC, task.id ASC"
    );
    let rows = query(&children)
        .bind(id)
        .bind(actor)
        .bind(global)
        .fetch_all(connection)
        .await?;
    if summary {
        let children = rows
            .into_iter()
            .map(ChildSummary::from_row)
            .collect::<Result<_, _>>()?;
        Ok(Some(Children::Summary(children)))
    } else {
        let children = rows
            .into_iter()
            .map(project_row)
            .collect::<Result<_, _>>()?;
        Ok(Some(Children::Full(children)))
    }
}
