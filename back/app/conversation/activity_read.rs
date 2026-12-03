//! Room-scoped public summaries of durable Conversation rounds.

use std::collections::BTreeMap;

use galaris_database::{Error, PgConnection, Row, query, query_scalar};
use galaris_messenger::standalone_room_read::visible_room_message_ids;
use serde::Serialize;
use serde_json::Value;

#[derive(Serialize)]
pub struct Activity {
    id: String,
    response_message_id: Option<String>,
    message_ids: Vec<String>,
    topic_id: Option<String>,
    status: String,
    control_action: Option<String>,
    available_actions: &'static [&'static str],
    attempt: i32,
    response_only: bool,
    effect_started: bool,
    tools_used: Vec<String>,
    execution_time: f64,
    cost: f64,
    process_started: bool,
    created_at: String,
    finished_at: Option<String>,
}

#[derive(Serialize)]
pub struct Page {
    items: Vec<Activity>,
    total: i64,
    page: i64,
    page_size: i64,
    // The durable projection never reconstructs an ephemeral stream from a
    // round status or a stale attempt. No native stream is supplied here.
    runtime: Option<()>,
}

/// The caller checks the exact Room audience on this same read-only snapshot.
/// Authorization is applied to the Room before count/page; message pointers
/// are then intersected with Messenger's own visible journal on that snapshot.
/// A withheld message does not hide an otherwise valid round or change its
/// position in the activity page.
pub async fn read(
    db: &mut PgConnection,
    room: &str,
    page: i64,
    page_size: i64,
) -> Result<Page, Error> {
    let total = query_scalar(
        "SELECT count(*) FROM public.conversation_rounds WHERE room_id=$1::text::uuid",
    )
    .bind(room)
    .fetch_one(&mut *db)
    .await?;
    let offset = page.saturating_sub(1).saturating_mul(page_size);
    let rows = query(
        r#"WITH page AS MATERIALIZED (
            SELECT id,topic_id,status,control_action,attempt_count,response_only,effect_started,
                   contact_authorization_pending,voice_session_id,delivery_state,resolved_by_round_id,
                   execution_result->'execution_time' AS elapsed, execution_result->'cost' AS cost,
                   CASE WHEN jsonb_typeof(execution_result->'tools_used')='array'
                        THEN execution_result->'tools_used' END AS tools,created_at,finished_at
              FROM public.conversation_rounds WHERE room_id=$1::text::uuid
              ORDER BY created_at DESC,id DESC LIMIT $2 OFFSET $3
         )
         SELECT id::text,topic_id::text,status,control_action,attempt_count,response_only,effect_started,
                contact_authorization_pending,voice_session_id IS NOT NULL AS voice,delivery_state,
                resolved_by_round_id IS NOT NULL AS resolved,elapsed,cost,
                EXISTS(SELECT 1 FROM public.conversation_process_links AS link WHERE link.round_id=page.id) AS process_started,
                (SELECT jsonb_agg(CASE jsonb_typeof(value)
                        WHEN 'string' THEN to_jsonb(left(value #>> '{}',200))
                        WHEN 'boolean' THEN value WHEN 'number' THEN value WHEN 'null' THEN value END ORDER BY ordinal)
                   FROM jsonb_array_elements(page.tools) WITH ORDINALITY AS tool(value,ordinal)
                  WHERE ordinal<=100 AND jsonb_typeof(value) IN ('string','boolean','number','null')) AS tools,
                to_char(created_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"Z"') AS created_at,
                to_char(finished_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"Z"') AS finished_at
           FROM page ORDER BY created_at DESC,id DESC"#,
    ).bind(room).bind(page_size).bind(offset).fetch_all(&mut *db).await?;
    let ids = rows
        .iter()
        .map(|row| row.try_get::<String, _>("id"))
        .collect::<Result<Vec<_>, _>>()?;
    let mut pointers = BTreeMap::<String, Vec<(String, bool)>>::new();
    if !ids.is_empty() {
        let links = query(
            "SELECT round_id::text,message_id::text,role='output' AS output FROM public.conversation_round_messages
              WHERE round_id=ANY($1::text[]::uuid[])
              ORDER BY round_id,response_sequence ASC NULLS LAST,sequence",
        ).bind(&ids).fetch_all(&mut *db).await?;
        let candidates = links
            .iter()
            .map(|row| row.try_get::<String, _>("message_id"))
            .collect::<Result<Vec<_>, _>>()?;
        let visible = visible_room_message_ids(db, room, &candidates).await?;
        for row in links {
            let id: String = row.try_get("message_id")?;
            if visible.contains(&id) {
                pointers
                    .entry(row.try_get("round_id")?)
                    .or_default()
                    .push((id, row.try_get("output")?));
            }
        }
    }
    let mut items = Vec::with_capacity(rows.len());
    for (row, id) in rows.into_iter().zip(ids) {
        let links = pointers.remove(&id).unwrap_or_default();
        let response = links
            .iter()
            .rev()
            .find(|(_, output)| *output)
            .map(|(id, _)| id.clone());
        let status: String = row.try_get("status")?;
        let control: Option<String> = row.try_get("control_action")?;
        let response_only = row.try_get("response_only")?;
        let available_actions = actions(
            &status,
            control.as_deref(),
            response_only,
            row.try_get("contact_authorization_pending")?,
            row.try_get("voice")?,
            row.try_get("delivery_state")?,
            row.try_get("resolved")?,
        );
        items.push(Activity {
            id,
            response_message_id: response,
            message_ids: links.into_iter().map(|(id, _)| id).collect(),
            topic_id: row.try_get("topic_id")?,
            status,
            control_action: control,
            available_actions,
            attempt: row.try_get("attempt_count")?,
            response_only,
            effect_started: row.try_get("effect_started")?,
            tools_used: tools(row.try_get("tools")?),
            execution_time: number(row.try_get("elapsed")?),
            cost: number(row.try_get("cost")?),
            process_started: row.try_get("process_started")?,
            created_at: utc(row.try_get("created_at")?),
            finished_at: row.try_get::<Option<&str>, _>("finished_at")?.map(utc),
        });
    }
    Ok(Page {
        items,
        total,
        page,
        page_size,
        runtime: None,
    })
}

fn utc(value: &str) -> String {
    value
        .strip_suffix(".000000Z")
        .map_or_else(|| value.into(), |seconds| format!("{seconds}Z"))
}

fn number(value: Option<Value>) -> f64 {
    value
        .and_then(|number| number.as_f64())
        .filter(|number| number.is_finite() && *number >= 0.0)
        .unwrap_or(0.0)
}

fn tools(value: Option<Value>) -> Vec<String> {
    let Some(Value::Array(values)) = value else {
        return Vec::new();
    };
    values
        .into_iter()
        .filter_map(|value| match value {
            Value::String(name) => Some(name),
            Value::Bool(true) => Some("True".into()),
            Value::Bool(false) => Some("False".into()),
            Value::Number(number) => Some(number.to_string().chars().take(200).collect()),
            Value::Null => Some("None".into()),
            _ => None,
        })
        .collect()
}

fn actions(
    status: &str,
    request: Option<&str>,
    response_only: bool,
    awaiting_contact: bool,
    voice: bool,
    delivery: &str,
    resolved: bool,
) -> &'static [&'static str] {
    if awaiting_contact && matches!(status, "PAUSED" | "CANCELLED") {
        return if status == "PAUSED" { &["stop"] } else { &[] };
    }
    if voice || matches!(delivery, "SENDING" | "UNKNOWN" | "DELIVERED") {
        return &[];
    }
    match request {
        Some("pause" | "respond") => return &["stop"],
        Some("stop") => return &[],
        _ => (),
    }
    match status {
        "FROZEN" | "CLAIMED" | "RUNNING" | "WAITING_APPROVAL" => {
            if response_only {
                &["pause", "stop"]
            } else {
                &["pause", "stop", "respond"]
            }
        }
        "PAUSED" => &["resume", "stop", "respond"],
        "CANCELLED" if !resolved => &["restart"],
        _ => &[],
    }
}
