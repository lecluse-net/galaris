//! Compact, agent-scoped Task tools for an authenticated Conversation turn.
//! Human HTTP projection and Task-execution tool projection are distinct.

use galaris_database::{Error, PgRow, Postgres, Row, Transaction, query};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::activity_read::{Work, active_children, operations};
use crate::recent_read::uuid;

#[path = "conversation_read_progress.rs"]
mod progress;

#[cfg(test)]
#[path = "conversation_read_tests.rs"]
mod tests;

/// Server-owned scope from the current locked dialogue. The composition must
/// attest the owner and active connection in this transaction before each
/// call. This is intentionally not deserializable from model arguments.
pub struct RoomScope<'a> {
    pub room: &'a str,
    pub connection: i32,
    pub agent: i32,
    pub requester: i32,
}

impl RoomScope<'_> {
    fn valid(&self) -> bool {
        self.connection > 0 && self.agent > 0 && self.requester > 0
            && uuid(self.room).as_deref() == Some(self.room)
    }
}

/// The live Task Service administration scope supplied by its owning port.
/// Ordinary enabled usage and personal administration both include the agent
/// itself. Team membership is not authority without the corresponding grant.
pub enum Delegation<'a> {
    Own,
    Agents(&'a [i32]),
    Global,
}

impl Delegation<'_> {
    fn agents(&self) -> &[i32] {
        match self { Self::Agents(ids) => ids, _ => &[] }
    }
}

const FIELDS: &str = r#"
    t.id::text, t.label, t.agent_id, t.status::text AS phase, t.objective, t.paused, t.revision,
    t.parent_id::text AS parent, t.source_task_id::text AS source,
    t.lease_token IS NOT NULL AS leased, t.plan IS NOT NULL AND t.plan <> 'null'::jsonb AS planned,
    coalesce(replace(to_char(t.updated_at AT TIME ZONE 'UTC','YYYY-MM-DD HH24:MI:SS.US'), '.000000', '')
        || '+00:00', '') AS updated,
    left(coalesce(t.last_error,''),1000) AS last_error,
    jsonb_build_object('working_set',t.data->'working_set','work_plan',t.data->'work_plan',
        'awaiting_reply',t.data->'awaiting_reply','resolved_by_task_id',t.data->'resolved_by_task_id',
        'pause_reasons',t.data->'pause_reasons','clarification_questions',t.data->'clarification_questions',
        '_replacement',t.data->'_replacement','_agent_run_identity',t.data->'_agent_run_identity',
        '_agent_run_checkpoint',t.data->'_agent_run_checkpoint') AS body
"#;

const OWNERS: &str = "$3 OR t.agent_id = $1 OR t.agent_id = ANY($2::integer[])";
const URI: &str = "galaris://task/";

pub fn task_selector(raw: &str) -> Option<String> {
    let raw = raw.trim();
    uuid(raw.strip_prefix(URI).unwrap_or(raw))
}

/// `task_get` intentionally allows an otherwise visible Task from another
/// room. Own, delegated and directly requested Tasks use the same ACL as the
/// legacy tool. The current dialogue authenticates the caller, not the target.
pub async fn get(
    tx: &mut Transaction<'_, Postgres>, room: &RoomScope<'_>, delegation: Delegation<'_>, task_id: &str,
) -> Result<Option<Value>, Error> {
    if !room.valid() { return Ok(None); }
    let Some(id) = task_selector(task_id) else { return Ok(None); };
    let sql = format!("SELECT {FIELDS}, CASE WHEN jsonb_typeof(t.execution_result->'result')='string'
                THEN left(t.execution_result->>'result',6000) ELSE '' END AS answer
        FROM public.tasks t WHERE t.deleted_at IS NULL AND ({OWNERS} OR t.requester_agent_id=$1)
          AND t.id=$4::text::uuid");
    let row = query(&sql).bind(room.agent).bind(delegation.agents()).bind(matches!(delegation, Delegation::Global))
        .bind(&id).fetch_optional(&mut **tx).await?;
    let Some(row) = row else { return Ok(None); };
    let data: Value = row.try_get("body")?;
    let mut children = active_children(tx, &[id.clone()]).await?;
    let progress = progress::read(tx, &id, &data["work_plan"]).await?;
    compact(&row, data, children.remove(&id).unwrap_or_default(), Some(progress)).map(Some)
}

#[derive(Clone, Copy)]
pub enum SavedRead { Get, List }

/// Reauthorize exactly the rows disclosed by the original read, without
/// selecting their result, label, objective or current collection. The old
/// observation need not agree with today's values, but every original row
/// must still be readable. Keep those permissions locked until delivery.
pub async fn revalidate_targets(
    tx: &mut Transaction<'_, Postgres>, room: &RoomScope<'_>, delegation: Delegation<'_>,
    read: SavedRead, ids: &[String],
) -> Result<bool, Error> {
    let list = matches!(read, SavedRead::List);
    if !room.valid() || (!list && ids.len() != 1) || ids.len() > 20
        || ids.iter().enumerate().any(|(i, id)| {
            uuid(id).as_deref() != Some(id.as_str()) || ids[..i].contains(id)
        })
    { return Ok(false); }
    if ids.is_empty() { return Ok(true); }
    let sql = format!("SELECT t.id::text FROM public.tasks t
          WHERE t.id=ANY($4::text[]::uuid[]) AND t.deleted_at IS NULL
            AND ({OWNERS} OR (NOT $5 AND t.requester_agent_id=$1))
            AND (NOT $5 OR (t.parent_id IS NULL AND t.messenger_connection_id=$6 AND t.message_group_id=$7))
          ORDER BY t.id FOR SHARE OF t SKIP LOCKED");
    let visible = galaris_database::query_scalar::<_, String>(&sql)
        .bind(room.agent).bind(delegation.agents()).bind(matches!(delegation, Delegation::Global))
        .bind(ids).bind(list).bind(room.connection).bind(room.room).fetch_all(&mut **tx).await?;
    Ok(visible.len() == ids.len())
}

/// `task_list` keeps the exact dialogue and root filter even for a global
/// administrator. A directly requesting Agent is not a Task manager.
pub async fn list(
    tx: &mut Transaction<'_, Postgres>, room: &RoomScope<'_>, delegation: Delegation<'_>,
    active_only: bool, limit: i64,
) -> Result<Vec<Value>, Error> {
    if !room.valid() { return Ok(Vec::new()); }
    let sql = format!("SELECT {FIELDS} FROM public.tasks t WHERE t.deleted_at IS NULL AND ({OWNERS}) AND t.parent_id IS NULL
        AND t.messenger_connection_id=$4 AND t.message_group_id=$5
        AND (NOT $6 OR t.status NOT IN ('SUCCESS','ERROR'))
        ORDER BY t.updated_at DESC, t.id DESC LIMIT $7");
    let rows = query(&sql).bind(room.agent).bind(delegation.agents()).bind(matches!(delegation, Delegation::Global))
        .bind(room.connection).bind(room.room).bind(active_only).bind(limit.clamp(1, 20))
        .fetch_all(&mut **tx).await?;
    let ids = rows.iter().map(|row| row.try_get::<String, _>("id")).collect::<Result<Vec<_>, _>>()?;
    let mut children = active_children(tx, &ids).await?;
    rows.iter().zip(ids).map(|(row, id)| compact(
        row, row.try_get("body")?, children.remove(&id).unwrap_or_default(), None,
    )).collect()
}

#[derive(Deserialize)]
struct WorkingSet {
    #[serde(default)]
    resources: Vec<Resource>,
}

#[derive(Deserialize)]
struct Resource {
    resource_type: String,
    role: String,
    reference: String,
    #[serde(default)]
    label: String,
    revision: Option<i64>,
    #[serde(default)]
    state: ResourceState,
}

#[derive(Deserialize, Default, PartialEq, Eq)]
#[serde(rename_all="snake_case")]
enum ResourceState { #[default] Active, Superseded, Stale, Failed }

fn working_set(raw: &Value, limit: usize) -> Result<Value, Error> {
    if !raw.is_object() { return Ok(json!([])); }
    let invalid = || Error::Protocol("invalid conversation Task working set".into());
    if raw.get("schema_version").is_some_and(|version| version != "galaris.working-set/v1")
        || raw.get("version").is_some_and(|version| version.as_u64().is_none())
    {
        return Err(invalid());
    }
    let work: WorkingSet = serde_json::from_value(raw.clone()).map_err(|_| invalid())?;
    let valid = |value: &str, min, max| (min..=max).contains(&value.chars().count());
    if work.resources.iter().any(|resource| {
        !valid(&resource.resource_type, 1, 80) || !valid(&resource.role, 1, 160)
            || !valid(&resource.reference, 1, 2000) || !valid(&resource.label, 0, 500)
            || resource.revision.is_some_and(|revision| revision < 1)
    }) { return Err(invalid()); }
    Ok(json!(work.resources.into_iter().filter(|resource| resource.state == ResourceState::Active)
        .take(limit).map(|resource| json!({
            "resource_type":resource.resource_type,"role":resource.role,"reference":resource.reference,
            "label":resource.label,"revision":resource.revision,"state":"active",
        })).collect::<Vec<_>>()))
}

fn compact(row: &PgRow, data: Value, children: Vec<Work>, progress: Option<Value>) -> Result<Value, Error> {
    let detailed = progress.is_some();
    let (objective_limit, error_limit, resources) = if detailed { (2000, 1000, 25) } else { (500, 500, 10) };
    let set = working_set(&data["working_set"], resources)?;
    let work = Work {
        id: row.try_get("id")?, agent: row.try_get("agent_id")?, phase: row.try_get("phase")?,
        data, objective: row.try_get("objective")?, plan: row.try_get("planned")?,
    };
    let objective = work.objective.as_deref().unwrap_or_default();
    let last_error: &str = row.try_get("last_error")?;
    let paused: bool = row.try_get("paused")?;
    let mut output = operations(&work, &children, row.try_get("parent")?, row.try_get("source")?,
                                paused, row.try_get("leased")?);
    let fields = output.as_object_mut().expect("Task operations returns an object");
    fields.extend([
        ("id".into(), json!(work.id)), ("resource_uri".into(), json!(format!("{URI}{}", work.id))),
        ("label".into(), json!(row.try_get::<&str, _>("label")?)), ("status".into(), json!(work.phase)),
        ("paused".into(), json!(paused)), ("revision".into(), json!(row.try_get::<i32, _>("revision")?)),
        ("progress".into(), progress.unwrap_or_default()), ("working_set".into(), set),
        ("last_error".into(), json!(last_error.chars().take(error_limit).collect::<String>())),
        ("updated_at".into(), json!(row.try_get::<&str, _>("updated")?)),
        ("objective".into(), json!(objective.chars().take(objective_limit).collect::<String>())),
        ("objective_truncated".into(), json!(objective.chars().nth(objective_limit).is_some())),
    ]);
    if detailed { fields.insert("result".into(), json!(row.try_get::<&str, _>("answer")?)); }
    else { fields.insert("conversation_scope_match".into(), json!(true)); }
    Ok(output)
}
