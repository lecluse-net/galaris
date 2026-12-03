//! The browser's Task pages and flat snapshots. Human scope is not Agent-tool Service scope.

use std::{collections::BTreeMap, fmt::Write};

use chrono::NaiveDate;
use galaris_database::{Error, PgConnection, PgRow, Row, query};
use serde::Serialize;
use serde_json::{Value, json};

use crate::live_projection::{credential_key, redact_bearer};

pub const READ_PRIVILEGES: &[&str] = &["TASK_ACCESS", "TASK_EDIT"];

#[derive(Default)]
pub struct Filters {
    pub agent_id: Option<i64>,
    pub goal_id: Option<String>,
    pub topic_id: Option<String>,
    pub search: Option<String>,
    pub errors_only: bool,
    pub paused_only: bool,
    pub active: Option<bool>,
    pub date_from: Option<String>,
    pub date_to: Option<String>,
}

#[derive(Serialize)]
pub struct RecentPage {
    items: Vec<Value>,
    total: i64,
    summary: Summary,
}

#[derive(Serialize)]
struct Summary {
    running: i64,
    completed: i64,
    paused: i64,
    errors: i64,
}

const RUNNING: &str = "task.status NOT IN ('SUCCESS', 'ERROR') AND NOT task.paused";
const PAUSED: &str = "task.status NOT IN ('SUCCESS', 'ERROR') AND task.paused";
const ERROR: &str =
    r#"task.status = 'ERROR' AND (task.data @> '{"plan_skipped":true}'::jsonb) IS NOT TRUE"#;

enum Bind<'a> {
    Integer(i64),
    Text(&'a str),
    Patterns(Vec<String>),
}

impl Filters {
    fn state(&self) -> String {
        let mut state = String::from("TRUE");
        if self.errors_only {
            state.push_str(&format!(" AND ({ERROR})"));
        }
        if self.paused_only {
            state.push_str(&format!(" AND ({PAUSED})"));
        }
        match self.active {
            Some(true) => state.push_str(&format!(" AND ({RUNNING})")),
            Some(false) => state.push_str(&format!(" AND NOT ({RUNNING})")),
            None => (),
        }
        state
    }

    fn base(&self, user: i32, global: bool) -> (String, Vec<Bind<'_>>) {
        let patterns: Vec<_> = self
            .search
            .as_deref()
            .unwrap_or_default()
            .split(|c: char| c.is_whitespace() || matches!(c, '\u{1c}'..='\u{1f}'))
            .filter(|term| !term.is_empty())
            .map(|term| format!("%{term}%"))
            .collect();
        let searching = !patterns.is_empty();
        let mut sql = String::from(" FROM public.tasks AS task");
        if searching {
            sql.push_str(" LEFT JOIN public.agents AS agent ON agent.id = task.agent_id AND agent.deleted_at IS NULL");
        }
        sql.push_str(" WHERE task.deleted_at IS NULL");
        let mut args = Vec::new();
        let mut add = |value, template: &str| {
            args.push(value);
            sql.push_str(&template.replace("#ARG#", &format!("${}", args.len())));
        };
        if !global {
            add(
                Bind::Integer(user.into()),
                " AND task.agent_id IN (
                SELECT managed.id FROM public.agents AS managed
                WHERE managed.user_id = #ARG#::bigint AND managed.deleted_at IS NULL)",
            );
        }
        if let Some(id) = self.agent_id {
            add(Bind::Integer(id), " AND task.agent_id = #ARG#::bigint");
        }
        if let Some(id) = self.goal_id.as_deref() {
            add(Bind::Text(id), " AND task.goal_id = #ARG#::text::uuid");
        }
        if let Some(id) = self.topic_id.as_deref() {
            add(Bind::Text(id), " AND task.topic_id = #ARG#::text::uuid");
        }
        if let Some(from) = self.date_from.as_deref() {
            add(
                Bind::Text(from),
                " AND task.created_at >= (#ARG#::text::date::timestamp AT TIME ZONE 'UTC')",
            );
        }
        if let Some(to) = self.date_to.as_deref() {
            add(
                Bind::Text(to),
                " AND task.created_at < ((#ARG#::text::date + 1)::timestamp AT TIME ZONE 'UTC')",
            );
        }
        if searching {
            add(Bind::Patterns(patterns), " AND NOT EXISTS (SELECT 1 FROM unnest(#ARG#::text[]) AS terms(pattern)
                WHERE (task.label ILIKE pattern OR task.objective ILIKE pattern OR task.feedback ILIKE pattern
                    OR task.message_platform ILIKE pattern OR task.message_group_id ILIKE pattern
                    OR task.requester_agent_id::text ILIKE pattern OR task.status::text ILIKE pattern
                    OR task.data::text ILIKE pattern OR task.dispatch_result::text ILIKE pattern
                    OR task.execution_result::text ILIKE pattern OR task.messages::text ILIKE pattern
                    OR agent.first_name ILIKE pattern OR agent.last_name ILIKE pattern
                    OR agent.code ILIKE pattern OR agent.job_title ILIKE pattern) IS NOT TRUE)");
        }
        (sql, args)
    }
}

/// Preserve UTC date boundaries independently of the deployment's local timezone.
pub fn date(value: &str) -> Option<String> {
    if value.len() != 10 || value.as_bytes()[4] != b'-' || value.as_bytes()[7] != b'-' {
        return None;
    }
    let parsed = NaiveDate::parse_from_str(value, "%Y-%m-%d").ok()?;
    (parsed >= NaiveDate::from_ymd_opt(1, 1, 1)?).then(|| parsed.to_string())
}

pub fn uuid(value: &str) -> Option<String> {
    let value = value
        .strip_prefix("urn:uuid:")
        .or_else(|| value.strip_prefix('{')?.strip_suffix('}'))
        .unwrap_or(value);
    if value.len() != 32 && value.len() != 36 {
        return None;
    }
    let mut digits = String::with_capacity(36);
    for (index, byte) in value.bytes().enumerate() {
        if value.len() == 36 && matches!(index, 8 | 13 | 18 | 23) {
            if byte != b'-' {
                return None;
            }
            continue;
        }
        if !byte.is_ascii_hexdigit() {
            return None;
        }
        if matches!(digits.len(), 8 | 13 | 18 | 23) {
            digits.push('-');
        }
        digits.push(byte.to_ascii_lowercase() as char);
    }
    Some(digits)
}

/// Read counts and ordered page from the caller's existing repeatable-read
/// authorization snapshot. Page SQL selects IDs first so off-page JSON/HTML
/// payloads aren't serialized or loaded as part of the list projection.
pub async fn read(
    connection: &mut PgConnection,
    actor: i32,
    effective_codes: &[String],
    filters: Filters,
    skip: i64,
    limit: i64,
) -> Result<RecentPage, Error> {
    let global = can_manage_all(effective_codes);
    let (base, args) = filters.base(actor, global);
    let state = filters.state();
    macro_rules! bound {
        ($statement:expr) => {{
            let mut query = query($statement);
            for value in &args {
                query = match value {
                    Bind::Integer(value) => query.bind(*value),
                    Bind::Text(value) => query.bind(*value),
                    Bind::Patterns(value) => query.bind(value),
                };
            }
            query
        }};
    }
    let stats = format!("SELECT count(*) FILTER (WHERE {state}) AS total,
        count(*) FILTER (WHERE {RUNNING}) AS running, count(*) FILTER (WHERE task.status = 'SUCCESS') AS completed,
        count(*) FILTER (WHERE {PAUSED}) AS paused, count(*) FILTER (WHERE {ERROR}) AS errors {base}");
    let stats = bound!(&stats).fetch_one(&mut *connection).await?;
    let summary = Summary {
        running: stats.try_get("running")?,
        completed: stats.try_get("completed")?,
        paused: stats.try_get("paused")?,
        errors: stats.try_get("errors")?,
    };
    let page = format!(
        "WITH page AS MATERIALIZED (SELECT task.id, task.created_at {base} AND {state}
        ORDER BY task.created_at DESC, task.id DESC OFFSET ${} LIMIT ${})
        SELECT {PUBLIC_FIELDS} FROM page JOIN public.tasks AS task ON task.id = page.id
        ORDER BY page.created_at DESC, page.id DESC",
        args.len() + 1,
        args.len() + 2
    );
    let rows = bound!(&page)
        .bind(skip)
        .bind(limit)
        .fetch_all(connection)
        .await?;
    let items = rows
        .into_iter()
        .map(project_row)
        .collect::<Result<_, Error>>()?;
    Ok(RecentPage {
        items,
        total: stats.try_get("total")?,
        summary,
    })
}

pub enum Collection {
    All {
        skip: i64,
        limit: i64,
        agent: Option<i64>,
        goal: Option<String>,
    },
    Active {
        limit: i64,
    },
}

/// Existing browser collection routes order by last modification, not by
/// creation. The dashboard never lists queued CREATE or paused Tasks as active.
pub async fn read_collection(
    connection: &mut PgConnection,
    actor: i32,
    effective_codes: &[String],
    collection: Collection,
) -> Result<Vec<Value>, Error> {
    let active = matches!(collection, Collection::Active { .. });
    let (skip, limit, agent, goal) = match collection {
        Collection::All {
            skip,
            limit,
            agent,
            goal,
        } => (skip, limit, agent, goal),
        Collection::Active { limit } => (0, limit, None, None),
    };
    let filter = if active {
        "AND task.status IN ('DISPATCH', 'EXEC', 'PLAN') AND NOT task.paused"
    } else {
        ""
    };
    let tie_break = if active { ", page.id DESC" } else { "" };
    let statement = format!(
        "WITH page AS MATERIALIZED (
            SELECT task.id, task.updated_at FROM public.tasks AS task
            WHERE task.deleted_at IS NULL AND ($3::bigint IS NULL OR task.agent_id = $3)
              AND ($4::text IS NULL OR task.goal_id = $4::text::uuid)
              AND ($2 OR EXISTS (SELECT 1 FROM public.agents AS manager
                  WHERE manager.id = task.agent_id AND manager.user_id = $1 AND manager.deleted_at IS NULL))
              {filter}
            ORDER BY task.updated_at DESC{} OFFSET $5 LIMIT $6
        )
        SELECT {PUBLIC_FIELDS} FROM page JOIN public.tasks AS task ON task.id = page.id
        ORDER BY page.updated_at DESC{tie_break}",
        if active { ", task.id DESC" } else { "" },
    );
    let rows = query(&statement)
        .bind(actor)
        .bind(can_manage_all(effective_codes))
        .bind(agent)
        .bind(goal)
        .bind(skip)
        .bind(limit)
        .fetch_all(connection)
        .await?;
    rows.into_iter().map(project_row).collect()
}

/// Same authorized flat projection for the detail panel and its complete
/// snapshot refresh. Unlike the global recent page, a detail always has an
/// owning Agent. Other managers cannot infer the existence of the Task.
pub async fn detail(
    connection: &mut PgConnection,
    actor: i32,
    effective_codes: &[String],
    id: &str,
) -> Result<Option<Value>, Error> {
    let statement = format!(
        "SELECT {PUBLIC_FIELDS} FROM public.tasks AS task
        WHERE task.id = $1::text::uuid AND task.deleted_at IS NULL AND task.agent_id IS NOT NULL
          AND ($3 OR EXISTS (
            SELECT 1 FROM public.agents AS manager
            WHERE manager.id = task.agent_id AND manager.user_id = $2 AND manager.deleted_at IS NULL
          ))"
    );
    query(&statement)
        .bind(id)
        .bind(actor)
        .bind(can_manage_all(effective_codes))
        .fetch_optional(connection)
        .await?
        .map(project_row)
        .transpose()
}

pub(crate) fn can_manage_all(effective_codes: &[String]) -> bool {
    effective_codes
        .iter()
        .any(|code| code == "AGENT_MANAGE_ALL")
}

pub(crate) fn project_row(row: PgRow) -> Result<Value, Error> {
    let raw: &str = row.try_get("fields")?;
    let mut fields: Value = serde_json::from_str(raw).map_err(invalid_projection)?;
    project_fields(&mut fields)?;
    Ok(fields)
}

fn invalid_projection(_: serde_json::Error) -> Error {
    Error::Protocol("invalid Task HTTP projection".into())
}

pub(crate) fn outcome<'a>(status: &'a str, data: &Value) -> &'a str {
    if data["plan_skipped"].as_bool() == Some(true) {
        "SKIPPED"
    } else if status == "SUCCESS"
        && data["objective_blocker"]
            .as_str()
            .is_some_and(|reason| !reason.trim().is_empty())
    {
        "BLOCKED"
    } else {
        status
    }
}

fn project_fields(fields: &mut Value) -> Result<(), Error> {
    let data = &fields["data"];
    let status = fields["status"]
        .as_str()
        .ok_or_else(|| Error::Protocol("invalid Task status".into()))?;
    let outcome = json!(outcome(status, data));
    let coordination = data["awaiting_reply"].is_object();
    let resolved = if coordination {
        data["resolved_by_task_id"].as_str().and_then(uuid)
    } else {
        None
    };
    fields["outcome"] = outcome;
    fields["coordination_type"] = if coordination {
        json!("await_reply")
    } else {
        Value::Null
    };
    fields["execution_expected"] = json!(!coordination);
    fields["is_coordination"] = json!(coordination);
    fields["resolved_by_task_id"] = json!(resolved);
    if let Some(messages) = fields["execution_result"]
        .get_mut("messages")
        .and_then(Value::as_array_mut)
    {
        for message in messages {
            for key in ["tool_arguments", "tool_result"] {
                if let Some(payload) = message.get_mut(key).filter(|payload| payload.is_object()) {
                    redact(payload);
                }
            }
        }
    }
    if let Some(messages) = fields["messages"].as_array_mut() {
        for message in messages {
            *message = task_message(message.take())?;
        }
    }
    Ok(())
}

fn redact(value: &mut Value) {
    match value {
        Value::Object(object) => {
            for (key, value) in object {
                if credential_key(key) {
                    *value = json!("[REDACTED]");
                } else {
                    redact(value);
                }
            }
        }
        Value::Array(values) => {
            for value in values {
                redact(value);
            }
        }
        Value::String(value) => *value = redact_bearer(value),
        _ => (),
    }
}

fn raw_uuid(value: &Value) -> Option<String> {
    value.as_str().and_then(uuid)
}
fn text(value: &Value) -> &str {
    value.as_str().unwrap_or("")
}

// MessageListType historically normalizes the current snapshot and the old
// nested Messenger snapshot before returning TaskSchema. Keep an allowlist:
// extra stored transport fields must not become new browser-visible fields.
pub(crate) fn task_message(message: Value) -> Result<Value, Error> {
    let object = message
        .as_object()
        .ok_or_else(|| Error::Protocol("invalid Task message projection".into()))?;
    let current = [
        "messenger_message_id",
        "external_message_id",
        "sender_external_id",
        "sender_display_name",
        "sender_agent_id",
        "sender_is_ai",
        "room_id",
        "room_external_id",
        "file_ids",
        "timestamp",
    ]
    .iter()
    .any(|key| object.contains_key(*key));
    let mut result = json!({
        "messenger_message_id": null, "external_message_id": "", "platform": "", "service_id": null,
        "service_code": "", "sender_id": null, "sender_external_id": "", "sender_display_name": "",
        "sender_contact_id": null, "sender_contact_label": null, "sender_agent_id": null, "sender_is_ai": false,
        "recipient_id": null, "recipient_external_id": "", "room_id": null, "room_external_id": "",
        "room_kind": "group", "text": "", "resource_uris": [], "file_ids": [], "attachments": [],
        "reply_to_external_id": null, "timestamp": 0,
    });
    let target = result.as_object_mut().expect("Task message object");
    for (field, value) in target.iter_mut() {
        if matches!(field.as_str(), "file_ids" | "attachments") {
            continue;
        }
        let visible_in_legacy = matches!(
            field.as_str(),
            "platform"
                | "service_id"
                | "service_code"
                | "sender_contact_id"
                | "sender_contact_label"
                | "text"
                | "resource_uris"
        );
        if (current || visible_in_legacy)
            && let Some(field_value) = object.get(field)
        {
            *value = field_value.clone();
        }
    }
    if !current {
        result["messenger_message_id"] = json!(raw_uuid(&message["local_id"]));
        let external = |value: &Value| {
            value
                .as_str()
                .map(str::to_owned)
                .or_else(|| {
                    value
                        .as_i64()
                        .filter(|id| *id != 0)
                        .map(|id| id.to_string())
                })
                .unwrap_or_default()
        };
        result["external_message_id"] = json!(external(&message["id"]));
        for (prefix, relation) in [
            ("sender", "sender"),
            ("recipient", "recipient"),
            ("room", "room"),
        ] {
            result[format!("{prefix}_id")] = json!(raw_uuid(&message[relation]["local_id"]));
            result[format!("{prefix}_external_id")] = json!(external(&message[relation]["id"]));
        }
        let sender = &message["sender"];
        result["sender_display_name"] = json!(text(&sender["display_name"]));
        result["sender_agent_id"] = sender["agent_id"].clone();
        result["sender_is_ai"] =
            json!(sender["is_ai"].as_bool().unwrap_or(false) || !sender["agent_id"].is_null());
        result["room_kind"] = json!(
            message["room"]["kind"]
                .as_str()
                .filter(|kind| !kind.is_empty())
                .unwrap_or("group")
        );
        result["reply_to_external_id"] = message["reply_to"].clone();
        result["timestamp"] = json!(
            message["time"]
                .as_i64()
                .or_else(|| message["time"].as_str()?.parse().ok())
                .unwrap_or(0)
        );
    }
    for key in [
        "messenger_message_id",
        "sender_id",
        "sender_contact_id",
        "recipient_id",
        "room_id",
    ] {
        if !result[key].is_null() {
            result[key] = json!(
                raw_uuid(&result[key])
                    .ok_or_else(|| Error::Protocol("invalid Task message reference".into()))?
            );
        }
    }
    let slots: Vec<_> = message["file_ids"]
        .as_array()
        .into_iter()
        .flatten()
        .map(raw_uuid)
        .collect();
    let mut ids = Vec::new();
    for id in slots.iter().flatten() {
        if !ids.contains(id) {
            ids.push(id.clone());
        }
    }
    let mut metadata = BTreeMap::new();
    for (index, item) in message["attachments"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
    {
        if !item.is_object() {
            continue;
        }
        let Some(id) = raw_uuid(&item["local_id"])
            .or_else(|| raw_uuid(&item["id"]))
            .or_else(|| slots.get(index).cloned().flatten())
        else {
            continue;
        };
        if !ids.contains(&id) {
            ids.push(id.clone());
        }
        metadata.entry(id).or_insert(item);
    }
    let service = text(&result["service_code"]);
    let room = text(&result["room_external_id"]);
    let attachments: Vec<_> = ids
        .iter()
        .map(|id| {
            let missing = Value::Null;
            let item = metadata.get(id).copied().unwrap_or(&missing);
            let historical = text(&item["uri"]);
            let uri = attachment_uri(service, room, id).unwrap_or_else(|| {
                if historical
                    .split_once("://")
                    .map_or(historical, |(scheme, _)| scheme)
                    .eq_ignore_ascii_case("messenger")
                {
                    String::new()
                } else {
                    historical.to_owned()
                }
            });
            let mime = item["mime"]
                .as_str()
                .filter(|mime| !mime.is_empty())
                .unwrap_or(text(&item["mime_type"]));
            let size = if item["size"].is_null() {
                &item["size_bytes"]
            } else {
                &item["size"]
            };
            json!({"id": id, "uri": uri, "name": text(&item["name"]), "mime": mime, "size": size,
            "kind": item["kind"].as_str().unwrap_or("other")})
        })
        .collect();
    result["file_ids"] = json!(ids);
    result["attachments"] = json!(attachments);
    Ok(result)
}

fn attachment_uri(service: &str, room: &str, id: &str) -> Option<String> {
    let scheme = service.trim();
    let room = room.trim();
    let mut bytes = scheme.bytes();
    if room.is_empty()
        || !bytes.next()?.is_ascii_lowercase()
        || !bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"+.-".contains(&b))
        || matches!(
            scheme,
            "console" | "document" | "galaris" | "memory" | "messenger" | "resource" | "workspace"
        )
    {
        return None;
    }
    let mut uri = format!("{scheme}://");
    for byte in room.bytes() {
        if byte.is_ascii_alphanumeric() || b"!$&'()*+,-.;=@_~:".contains(&byte) {
            uri.push(char::from(byte));
        } else {
            write!(uri, "%{byte:02X}").ok()?;
        }
    }
    uri.push('/');
    uri.push_str(id);
    Some(uri)
}

pub(crate) const PUBLIC_FIELDS: &str = r#"
    (jsonb_build_object(
        'id', task.id, 'revision', task.revision, 'label', task.label, 'objective', task.objective,
        'status', task.status, 'paused', task.paused, 'ai', task.ai, 'feedback', task.feedback, 'cost', task.cost,
        'effort', task.effort, 'forced_route', task.forced_route, 'forced_effort', task.forced_effort,
        'reasoning_effort_override', task.reasoning_effort_override, 'auto_approve', task.auto_approve,
        'agent_id', task.agent_id, 'goal_id', task.goal_id, 'requester_agent_id', task.requester_agent_id,
        'messenger_connection_id', task.messenger_connection_id, 'message_platform', task.message_platform,
        'message_group_id', task.message_group_id, 'dispatch_result', task.dispatch_result,
        'execution_result', task.execution_result, 'data', task.data, 'messages', task.messages,
        'parent_id', task.parent_id, 'source_task_id', task.source_task_id, 'plan', task.plan
    ) || jsonb_build_object(
        'objective_media_type', task.objective_media_type, 'content_profile', 'rich-text', 'content_profile_version', 1,
        'messenger_message_id', task.messenger_message_id, 'requester_user_id', task.requester_user_id,
        'topic_id', task.topic_id, 'contact_memory_item_id', task.contact_memory_item_id,
        'created_at', replace(to_char(task.created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US"Z"'), '.000000Z', 'Z'),
        'updated_at', replace(to_char(task.updated_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US"Z"'), '.000000Z', 'Z'),
        'deleted_at', NULL, 'created_by', task.created_by, 'updated_by', task.updated_by, 'deleted_by', task.deleted_by
    ))::text AS fields
"#;
