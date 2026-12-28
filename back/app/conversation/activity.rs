//! Public Chat activity projected from the canonical round and its inference journal.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::{Value, json};
use sqlx::{Acquire, FromRow, Postgres, Transaction};
use uuid::Uuid;

use super::{
    execution::{NATIVE_TEXT_WORKER, OriginClaim, directory},
    round_control::{NATIVE_ATTEMPT_FROM, NATIVE_ATTEMPT_WHERE, NATIVE_INPUT_LINKS, STOPPABLE},
    work_command::PREPARATION_WORKER,
};
use crate::app::harness::contracts::{AIMessage, AIResult, StreamMode};
use crate::app::llm::store::{Changes, stream};
use crate::core::params::crypto::Encryption;

mod persisted;
pub(super) mod receipts;

use crate::app::mcp::native::trace::INLINE_SECRET;

type Tx<'a> = Transaction<'a, Postgres>;

pub(crate) async fn round_in_room(
    pool: &sqlx::PgPool,
    round: Uuid,
    room: Uuid,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM public.conversation_rounds WHERE id=$1 AND room_id=$2)",
    )
    .bind(round)
    .bind(room)
    .fetch_one(pool)
    .await
}

pub(crate) async fn active_agents(
    db: &mut Tx<'_>,
    user: i32,
    role: Option<i32>,
) -> Result<Vec<i32>, sqlx::Error> {
    // A management grant widens dialogue scope, never personal room membership.
    // Only the native service has a stable, locally assigned user:<id> alias.
    let active = sqlx::query_scalar::<_, i32>(
        "SELECT DISTINCT c.agent_id
         FROM public.messenger_users u
         JOIN public.messenger_room_users m ON m.user_id = u.id
         JOIN public.messenger_rooms r ON r.id = m.room_id
         JOIN public.connections c ON c.id = r.connection_id AND c.service_id = u.service_id
         JOIN public.services s ON s.id = c.service_id
         WHERE c.agent_id IS NOT NULL AND r.conversation_type = 'text' AND s.code <> 'mail'
           AND r.deleted_at IS NULL AND u.deleted_at IS NULL AND NOT u.is_ai
           AND (u.galaris_user_id = $1 OR (s.code = 'chat' AND u.galaris_user_id IS NULL
                AND u.external_id = 'user:' || $1::integer::text))
           AND r.id IN (
             SELECT room_id FROM public.conversation_rounds
             WHERE voice_session_id IS NULL AND status IN ('FROZEN', 'CLAIMED', 'RUNNING')
               AND NOT contact_authorization_pending
               AND (control_action IS NULL OR control_action = 'respond')
             UNION ALL
             SELECT ds.room_id FROM public.deep_sessions ds
             JOIN public.deep_submissions sub ON sub.session_id = ds.id
             WHERE ds.closed_at IS NULL AND sub.state IN ('queued', 'running', 'steering')
               AND NOT sub.stop_requested
           )",
    )
    .bind(user)
    .fetch_all(&mut **db)
    .await?;
    let mut visible = crate::app::agent::dialogue::human_dialogue_subset(db, user, role, &active).await?;
    visible.sort_unstable();
    Ok(visible)
}

/// Rounds touching the room's visible message window.
/// $1 is the authorized room, $2 the optional first message in that window.
pub(crate) const ROOM_ROUNDS: &str = "
    SELECT r.id,r.topic_id
    FROM public.conversation_rounds r
    WHERE r.room_id=$1 AND ($2::uuid IS NULL OR EXISTS (
        SELECT FROM public.conversation_round_messages l
        JOIN public.messenger_messages m ON m.id=l.message_id AND m.messenger_room_id=$1
            AND m.deleted_at IS NULL
        JOIN public.messenger_messages anchor ON anchor.id=$2 AND anchor.messenger_room_id=$1
            AND anchor.deleted_at IS NULL
        WHERE l.round_id=r.id AND (m.created_at,m.id)>=(anchor.created_at,anchor.id)
    ))";

#[derive(Serialize)]
pub(crate) struct Page {
    items: Vec<Activity>,
    total: i64,
    page: i64,
    page_size: i64,
    runtime: Option<Runtime>,
}

#[derive(Serialize)]
struct Activity {
    id: Uuid,
    response_message_id: Option<Uuid>,
    message_ids: Vec<Uuid>,
    topic_id: Option<Uuid>,
    status: String,
    control_action: Option<String>,
    available_actions: Vec<&'static str>,
    attempt: i32,
    response_only: bool,
    effect_started: bool,
    tools_used: Vec<String>,
    execution_time: f64,
    cost: f64,
    process_started: bool,
    created_at: DateTime<Utc>,
    finished_at: Option<DateTime<Utc>>,
}

#[derive(Serialize)]
pub(crate) struct Detail {
    id: Uuid,
    status: String,
    success: bool,
    execution_time: f64,
    cost: f64,
    result: String,
    tools_used: Vec<String>,
    interactions: Vec<Interaction>,
    created_at: DateTime<Utc>,
    finished_at: Option<DateTime<Utc>>,
}

#[derive(Serialize)]
struct Interaction {
    sequence: usize,
    kind: &'static str,
    content: String,
    tool_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_call_external_id: Option<String>,
    arguments: Value,
    result: Value,
    success: bool,
    execution_time: f64,
    cost: f64,
}

#[derive(FromRow)]
struct Round {
    id: Uuid,
    topic_id: Option<Uuid>,
    status: String,
    control_action: Option<String>,
    attempt_count: i32,
    response_only: bool,
    effect_started: bool,
    execution_time: Option<Value>,
    cost: Option<Value>,
    tools_used: Vec<String>,
    process_started: bool,
    created_at: DateTime<Utc>,
    finished_at: Option<DateTime<Utc>>,
    can_stop: bool,
    can_pause: bool,
    can_resume: bool,
    #[sqlx(default)]
    can_respond: bool,
    #[sqlx(default)]
    can_restart: bool,
}

const ROUND_COLUMNS: &str = "r.id, r.topic_id, CASE WHEN r.status='PREPARING' THEN 'RUNNING' ELSE r.status END AS status,
    r.control_action, r.attempt_count,
    r.response_only, r.effect_started,
    r.execution_result->'execution_time' AS execution_time, r.execution_result->'cost' AS cost,
    ARRAY(
        SELECT regexp_replace(name#>>'{}', redaction.pattern, '\\1\\2[redacted]', 'gi')
        FROM jsonb_array_elements(CASE WHEN jsonb_typeof(r.execution_result->'tools_used')='array'
            THEN r.execution_result->'tools_used' ELSE '[]'::jsonb END)
            WITH ORDINALITY AS tool(name, ordinal)
        WHERE jsonb_typeof(name)='string' ORDER BY ordinal
    ) AS tools_used,
    EXISTS(SELECT FROM public.conversation_process_links p WHERE p.round_id=r.id) AS process_started,
    r.created_at, r.finished_at";

const JOURNAL_LINK: &str = "JOIN public.messenger_messages m ON m.id=l.message_id
    AND m.messenger_room_id=$1 AND m.platform='internal' AND m.deleted_at IS NULL
    AND m.metadata->'conversation_output_pending' IS DISTINCT FROM 'true'::jsonb";

const CAN_CONTINUE: &str = "CASE WHEN pg_input_is_valid(a.inference_admission->>'request_limit','bigint')
    THEN (SELECT count(*) FROM public.llm_calls c
           WHERE c.agent_run_id=r.id AND c.conversation_round_id=r.id AND c.purpose=i.request->>'purpose'
           AND c.agent_id::text=coalesce(i.authority#>>'{origin_claim,agent_id}',i.authority#>>'{origin_claim,round,agent_id}')
             AND c.work_id IS NULL AND c.deep_session_id IS NULL
             AND NOT EXISTS (SELECT FROM public.llm_call_events event
                 WHERE event.call_id=c.id AND event.sequence=1 AND event.payload->>'runtime'='rust'
                   AND event.payload#>>'{request,profile_fallback_from_call}' IS NOT NULL))
         < (a.inference_admission->>'request_limit')::bigint ELSE false END";

#[derive(Default)]
struct Links {
    messages: Vec<Uuid>,
    response: Option<Uuid>,
}

pub(crate) async fn list(
    db: &mut Tx<'_>,
    room: Uuid,
    page: i64,
    page_size: i64,
    coexist: bool,
    viewer: Option<(i32, &Encryption)>,
) -> Result<Page, sqlx::Error> {
    let total =
        sqlx::query_scalar("SELECT count(*) FROM public.conversation_rounds WHERE room_id=$1")
            .bind(room)
            .fetch_one(&mut **db)
            .await?;
    let offset = (page - 1).saturating_mul(page_size);
    let runtime = if total > 0 && !coexist {
        runtime(db, room, viewer, None).await?
    } else {
        None
    };
    if offset >= total {
        return Ok(Page { items: Vec::new(), total, page, page_size, runtime });
    }
    let rows = if coexist {
        persisted::rounds(db, room, offset, page_size).await?
    } else {
        native_rounds(db, room, offset, page_size).await?
    };
    build_page(db, room, rows, page, page_size, total, coexist, runtime).await
}

async fn native_rounds(
    db: &mut Tx<'_>,
    room: Uuid,
    offset: i64,
    page_size: i64,
) -> Result<Vec<Round>, sqlx::Error> {
    sqlx::query_as::<_, Round>(&format!(
        "SELECT {ROUND_COLUMNS},
             (({STOPPABLE}) AND native.bound IS TRUE AND (r.control_action IS NULL OR r.control_action IN ('pause','respond'))
                 AND (r.status IN ('FROZEN','PAUSED') AND r.lease_token IS NULL
                      OR r.status IN ('CLAIMED','RUNNING','PREPARING') AND r.lease_token IS NOT NULL)) AS can_stop,
             (({STOPPABLE}) AND r.control_action IS NULL AND native.can_continue IS TRUE
                 AND (r.status='FROZEN' AND r.lease_token IS NULL
                      OR r.status IN ('CLAIMED','RUNNING','PREPARING') AND r.lease_token IS NOT NULL)) IS TRUE AS can_pause,
             (({STOPPABLE}) AND r.control_action IS NULL AND native.can_continue IS TRUE
                 AND r.status='PAUSED' AND r.lease_token IS NULL
                 AND (native.preparation OR NOT EXISTS (SELECT FROM public.conversation_rounds other WHERE other.room_id=r.room_id
                     AND other.id<>r.id AND other.status IN ('FROZEN','CLAIMED','RUNNING','PAUSED','WAITING_APPROVAL'))))
                 AS can_resume,
             (({STOPPABLE}) AND NOT r.response_only AND r.control_action IS NULL
                 AND native.can_continue IS TRUE AND native.preparation IS FALSE
                 AND r.status IN ('PAUSED','CLAIMED','RUNNING')) AS can_respond,
             (({STOPPABLE}) AND r.control_action IS NULL AND native.preparation IS FALSE
                 AND r.status='CANCELLED' AND r.resolved_by_round_id IS NULL
                 AND NOT EXISTS (SELECT FROM public.conversation_rounds other WHERE other.room_id=r.room_id
                    AND other.id<>r.id AND other.status IN ('FROZEN','CLAIMED','RUNNING','WAITING_APPROVAL')))
                 AS can_restart
         FROM public.conversation_rounds r
         CROSS JOIN (SELECT $6::text AS pattern) redaction
         LEFT JOIN LATERAL (
             SELECT true AS bound, ({CAN_CONTINUE}) AS can_continue, a.worker_id=$4 AS preparation
             {NATIVE_ATTEMPT_FROM} {NATIVE_INPUT_LINKS} WHERE {NATIVE_ATTEMPT_WHERE}
         ) native ON r.status IN ('FROZEN','CLAIMED','RUNNING','PAUSED','PREPARING','CANCELLED')
         WHERE r.room_id=$1
         ORDER BY r.created_at DESC, r.id DESC OFFSET $2 LIMIT $5",
    ))
    .bind(room)
    .bind(offset)
    .bind(NATIVE_TEXT_WORKER)
    .bind(PREPARATION_WORKER)
    .bind(page_size)
    .bind(INLINE_SECRET)
    .fetch_all(&mut **db)
    .await
}

async fn build_page(
    db: &mut Tx<'_>,
    room: Uuid,
    rows: Vec<Round>,
    page: i64,
    page_size: i64,
    total: i64,
    coexist: bool,
    runtime: Option<Runtime>,
) -> Result<Page, sqlx::Error> {
    let ids = rows.iter().map(|round| round.id).collect::<Vec<_>>();
    let mut links = message_links(db, room, &ids, coexist).await?;
    let mut items = Vec::with_capacity(rows.len());
    for round in rows {
        let links = links.remove(&round.id).unwrap_or_default();
        let mut available_actions = Vec::new();
        if round.can_pause {
            available_actions.push("pause");
        }
        if round.can_resume {
            available_actions.push("resume");
        }
        if round.can_stop {
            available_actions.push("stop");
        }
        if round.can_respond {
            available_actions.push("respond");
        }
        if round.can_restart {
            available_actions.push("restart");
        }
        items.push(Activity {
            id: round.id,
            response_message_id: links.response,
            message_ids: links.messages,
            topic_id: round.topic_id,
            status: round.status,
            control_action: round.control_action,
            available_actions,
            attempt: round.attempt_count,
            response_only: round.response_only,
            effect_started: round.effect_started,
            tools_used: round.tools_used,
            execution_time: number(round.execution_time.as_ref()),
            cost: number(round.cost.as_ref()),
            process_started: round.process_started,
            created_at: round.created_at,
            finished_at: round.finished_at,
        });
    }
    if !coexist {
        receipts::include_history(db, &mut items, runtime.as_ref().map(|live| live.round_id)).await?;
    }
    if let Some(live) = &runtime
        && let Some(item) = items.iter_mut().find(|item| item.id == live.round_id)
    {
        receipts::include_names(&mut item.tools_used, &live.result.messages);
    }
    Ok(Page {
        items,
        total,
        page,
        page_size,
        runtime,
    })
}

async fn message_links(
    db: &mut Tx<'_>,
    room: Uuid,
    ids: &[Uuid],
    coexist: bool,
) -> Result<HashMap<Uuid, Links>, sqlx::Error> {
    let sql = if coexist {
        "SELECT l.round_id, l.message_id, l.role='output'
         FROM public.conversation_round_messages l
         JOIN public.messenger_messages m ON m.id=l.message_id AND m.messenger_room_id=$1
         WHERE l.round_id=ANY($2) ORDER BY l.round_id, l.response_sequence, l.sequence"
            .to_owned()
    } else {
        format!(
            "SELECT l.round_id, l.message_id, l.role='output' AND m.direction='outbound'
                AND m.status IN ('accepted','sent')
         FROM public.conversation_round_messages l {JOURNAL_LINK}
         WHERE l.round_id=ANY($2) ORDER BY l.round_id, l.response_sequence, l.sequence",
        )
    };
    let rows = sqlx::query_as::<_, (Uuid, Uuid, bool)>(&sql)
        .bind(room)
        .bind(ids)
        .fetch_all(&mut **db)
        .await?;
    let mut links = HashMap::<_, Links>::new();
    for (round, message, is_response) in rows {
        let entry = links.entry(round).or_default();
        entry.messages.push(message);
        if is_response {
            entry.response = Some(message);
        }
    }
    Ok(links)
}

pub(crate) async fn detail(
    db: &mut Tx<'_>,
    room: Uuid,
    id: Uuid,
    coexist: bool,
) -> Result<Option<Detail>, sqlx::Error> {
    if coexist {
        return persisted::detail(db, room, id).await;
    }
    #[derive(FromRow)]
    struct NativeDetail {
        #[sqlx(flatten)]
        round: Round,
        reply: Option<String>,
    }
    let Some(detail) = sqlx::query_as::<_, NativeDetail>(&format!(
        "SELECT {ROUND_COLUMNS}, false AS can_stop, false AS can_pause, false AS can_resume,
                (SELECT regexp_replace(m.text, redaction.pattern, '\\1\\2[redacted]', 'gi')
                 FROM public.conversation_round_messages l {JOURNAL_LINK}
                 WHERE l.round_id=r.id AND l.role='output' AND m.direction='outbound' AND m.status IN ('accepted','sent')
                 ORDER BY l.response_sequence DESC NULLS FIRST, l.sequence DESC LIMIT 1) AS reply
         FROM public.conversation_rounds r CROSS JOIN (SELECT $3::text AS pattern) redaction
         WHERE r.room_id=$1 AND r.id=$2",
    ))
    .bind(room)
    .bind(id)
    .bind(INLINE_SECRET)
    .fetch_optional(&mut **db)
    .await?
    else {
        return Ok(None);
    };
    let mut row = detail.round;
    let result = detail.reply.unwrap_or_default();
    let success = !matches!(
        row.status.as_str(),
        "FAILED" | "ERROR_RESOLVED" | "CANCELLED"
    );
    let tools = receipts::read(db, id).await?;
    receipts::include_names(&mut row.tools_used, &tools);
    let mut interactions = Vec::with_capacity(tools.len() + 1);
    for tool in tools {
        let mut step = interaction("tool_call", String::new(), tool.success);
        step.sequence = interactions.len();
        step.tool_name = tool.tool_name;
        step.tool_call_external_id = tool.tool_call_external_id;
        interactions.push(step);
    }
    if !result.trim().is_empty() {
        let mut answer = interaction("ai_message", result.clone(), true);
        answer.sequence = interactions.len();
        interactions.push(answer);
    }
    if matches!(row.status.as_str(), "FAILED" | "ERROR_RESOLVED") {
        let mut failure = interaction("error", "The conversation did not complete.".into(), false);
        failure.sequence = interactions.len();
        interactions.push(failure);
    }
    Ok(Some(Detail {
        id,
        status: row.status,
        success,
        result,
        interactions,
        execution_time: number(row.execution_time.as_ref()),
        cost: number(row.cost.as_ref()),
        tools_used: row.tools_used,
        created_at: row.created_at,
        finished_at: row.finished_at,
    }))
}

fn interaction(kind: &'static str, content: String, success: bool) -> Interaction {
    Interaction {
        sequence: 0,
        kind,
        content,
        tool_name: None,
        tool_call_external_id: None,
        arguments: json!({}),
        result: json!({}),
        success,
        execution_time: 0.0,
        cost: 0.0,
    }
}

#[derive(Serialize)]
pub(crate) struct Runtime {
    round_id: Uuid,
    kind: &'static str,
    sequence: i32,
    attempt: i32,
    topic_id: Option<Uuid>,
    message: Option<AIMessage>,
    result: AIResult,
    success: bool,
    streaming: bool,
    #[serde(skip)]
    updates: Option<Updates>,
}

struct Updates {
    data: tokio::sync::watch::Receiver<u64>,
    private: Option<tokio::sync::watch::Receiver<u64>>,
    control: tokio::sync::watch::Receiver<()>,
    changes: Changes,
}

impl Runtime {
    pub(crate) async fn wait_for_change(&mut self) -> bool {
        let Some(updates) = &mut self.updates else { return false };
        let changed = stream::wait_for_change(&mut updates.data, &mut updates.control, &mut updates.changes);
        if let Some(private) = &mut updates.private {
            // Admission may commit between taking the room snapshot and
            // subscribing. The first grant-bound frame also wakes readers
            // that still see the queued or tool-free call.
            if *private.borrow() == 0 {
                tokio::select! {
                    _ = changed => {},
                    // A pre-start slot can be evicted. A closed receiver
                    // must not cause a tight loop of room reads.
                    Ok(()) = private.changed() => {},
                }
            }
        } else {
            changed.await;
        }
        true
    }
}

#[derive(FromRow)]
struct CurrentRound {
    id: Uuid,
    topic_id: Option<Uuid>,
    status: String,
    attempt_count: i32,
    inference_id: Uuid,
    attempt_id: Uuid,
    latest_call: Option<Uuid>,
    requester_user_id: i32,
    origin_claim: Value,
    directory: Option<Value>,
    file_backed: bool,
    event_sequence: i32,
    live_lease: bool,
    image_input: bool,
    has_tools: bool,
    execution_time: Option<Value>,
    cost: Option<Value>,
    reply: Option<String>,
}

impl CurrentRound {
    async fn private_draft(
        &self,
        db: &mut Tx<'_>,
        viewer: Option<(i32, &Encryption)>,
        attempt: Uuid,
        call: Uuid,
    ) -> Result<String, sqlx::Error> {
        let Some((user, key)) = viewer.filter(|(user, _)| *user == self.requester_user_id) else {
            return Ok(String::new());
        };
        let Some(proof) = &self.directory else { return Ok(String::new()) };
        let Ok(claim @ OriginClaim::Round(_)) = serde_json::from_value(self.origin_claim.clone()) else {
            return Ok(String::new());
        };
        // Check the exact text already available at this read. A tool-only
        // turn has no draft and needs no additional grant locks.
        let (_, text) = stream_snapshot(self.inference_id, attempt, call).await?;
        if text.is_empty() {
            return Ok(text);
        }
        // The verifier maps database errors to inference errors. Isolate a
        // concurrent grant/lease edit so it can't abort the room history read.
        let mut check = db.begin().await?;
        let grants = directory::verify_at(&mut check, &claim, Some(user), proof, Some(key), None);
        if Box::pin(grants).await.is_ok() {
            check.commit().await?;
            Ok(text)
        } else {
            check.rollback().await?;
            Ok(String::new())
        }
    }
}

pub(crate) async fn runtime(
    db: &mut Tx<'_>,
    room: Uuid,
    viewer: Option<(i32, &Encryption)>,
    follow: Option<Uuid>,
) -> Result<Option<Runtime>, sqlx::Error> {
    // The latest visible terminal reply is useful even without WebSocket: the
    // browser reads messages first, so that request may predate its commit.
    let row = sqlx::query_as::<_, CurrentRound>(&format!(
        "SELECT r.id, r.topic_id, r.status, r.attempt_count, i.id AS inference_id,
                r.requester_user_id, i.authority->'origin_claim' AS origin_claim,
                a.inference_admission->'native_directory' AS directory,
                ia.id AS attempt_id, i.event_sequence, i.request ? 'run_file' AS file_backed,
                r.execution_result->'execution_time' AS execution_time,
                r.execution_result->'cost' AS cost,
                (r.attempt_count > 1 OR a.inference_admission->>'tool_calls_used' <> '0'
                    OR r.execution_result->'tools_used'->0 IS NOT NULL) IS TRUE AS has_tools,
                (SELECT c.id FROM public.llm_calls c WHERE c.inference_attempt_id=ia.id
                    AND c.conversation_round_id=r.id AND c.purpose='conversation.text'
                    ORDER BY c.started_at DESC, c.id DESC LIMIT 1) AS latest_call,
                COALESCE(r.lease_token=a.lease_token AND r.lease_expires_at>statement_timestamp()
                   AND (NOT (i.request ? 'run_file') OR (ia.status='running' AND i.status='running'
                       AND ia.lease_expires_at>statement_timestamp())), false) AS live_lease,
                i.authority ? 'conversation_image' AS image_input, response.reply
         FROM public.conversation_rounds r
         JOIN public.conversation_round_attempts a ON a.round_id=r.id AND a.attempt_number=r.attempt_count
              AND a.worker_id=$2
         JOIN public.llm_inferences i ON i.id=a.id AND i.requester_user_id=r.requester_user_id
              AND i.authority->>'source_kind'='conversation' AND i.request->>'purpose'='conversation.text'
              AND i.request#>>'{{origin,kind}}'='conversation' AND i.request#>>'{{origin,round_id}}'=r.id::text
              AND i.authority#>>'{{origin_claim,attempt_id}}'=a.id::text
              AND i.authority#>>'{{origin_claim,lease_token}}'=a.lease_token::text
         JOIN public.llm_inference_attempts ia ON ia.inference_id=i.id AND ia.number=i.generation
         {NATIVE_INPUT_LINKS}
         JOIN public.messenger_messages source ON source.id=inputs.ids[cardinality(inputs.ids)] AND source.messenger_room_id=r.room_id
              AND source.requester_user_id=r.requester_user_id AND source.direction='inbound'
              AND source.platform='internal' AND source.status='admitted' AND source.deleted_at IS NULL
         LEFT JOIN LATERAL (
             SELECT m.text AS reply FROM public.conversation_round_messages l
             JOIN public.messenger_messages m ON m.id=l.message_id AND m.messenger_room_id=r.room_id
                  AND m.connection_id=source.connection_id AND m.platform='internal' AND m.direction='outbound'
                  AND m.status IN ('accepted','sent') AND m.deleted_at IS NULL
                  AND m.metadata->>'conversation_round_id'=r.id::text
                  AND m.metadata->'conversation_output_pending' IS DISTINCT FROM 'true'::jsonb
             WHERE l.round_id=r.id AND l.role='output' AND NOT EXISTS (
                 SELECT FROM public.messenger_messages newer WHERE newer.messenger_room_id=r.room_id
                    AND newer.deleted_at IS NULL AND newer.journal_position>m.journal_position
                    AND newer.metadata->'conversation_output_pending' IS DISTINCT FROM 'true'::jsonb
             ) LIMIT 1
         ) response ON true
         WHERE r.room_id=$1 AND r.driver_code='internal' AND r.voice_session_id IS NULL
           AND r.control_action IS DISTINCT FROM 'stop'
           AND (r.status IN ('FROZEN','CLAIMED','RUNNING')
                OR (r.status='SUCCEEDED' AND r.delivery_state='DELIVERED' AND response.reply IS NOT NULL)
                OR ((r.status IN ('ERROR_RESOLVED','FAILED','CANCELLED','PAUSED')
                     OR (r.status='SUCCEEDED' AND r.delivery_state='SKIPPED')) AND NOT EXISTS (
                     SELECT FROM public.messenger_messages newer WHERE newer.messenger_room_id=r.room_id
                         AND newer.deleted_at IS NULL AND newer.journal_position>source.journal_position
                         AND newer.metadata->'conversation_output_pending' IS DISTINCT FROM 'true'::jsonb
                )))
         ORDER BY (r.status IN ('FROZEN','CLAIMED','RUNNING')) DESC, r.created_at DESC, r.id DESC LIMIT 1",
    )).bind(room).bind(NATIVE_TEXT_WORKER).fetch_optional(&mut **db).await?;
    let Some(row) = row else {
        return Ok(None);
    };
    if follow.is_some_and(|round| round != row.id) {
        return Ok(None);
    }
    let finished = !matches!(row.status.as_str(), "FROZEN" | "CLAIMED" | "RUNNING");
    let success = !finished || matches!(row.status.as_str(), "SUCCEEDED" | "PAUSED");
    // The inference may have settled just before the room publishes its
    // durable message. Do not send an empty draft over the last visible one.
    let streaming = !finished && row.file_backed && !row.image_input
        && (row.live_lease || row.latest_call.is_none())
        && (row.directory.is_none() || viewer.is_some_and(|(user, _)| user == row.requester_user_id));
    if follow.is_some() && !finished && !streaming {
        return Ok(None);
    }
    let attempt = if row.directory.is_some() {
        stream::conversation_preview(row.attempt_id)
    } else {
        row.attempt_id
    };
    let updates = (streaming && follow.is_some()).then(|| Updates {
        data: stream::subscribe(row.inference_id, attempt),
        private: row.directory.is_none().then(|| {
            stream::subscribe(row.inference_id, stream::conversation_preview(row.attempt_id))
        }),
        control: stream::controls(row.inference_id, attempt),
        changes: Changes::new(row.inference_id),
    });
    let mut sequence = row.event_sequence;
    let draft = match &row.reply {
        Some(text) if finished => text.clone(),
        // Image-derived text becomes visible after the source owner has checked
        // the attachment and the selected role for final publication.
        _ if row.image_input || finished || row.status == "FROZEN" || !row.live_lease => {
            String::new()
        }
        _ => match row.latest_call {
            None => String::new(),
            Some(call) if row.file_backed && row.directory.is_some() => {
                // This cursor is private. It must not advance the public
                // sequence past a later tool event or the terminal result.
                row.private_draft(db, viewer, attempt, call).await?
            }
            Some(call) if row.file_backed => {
                let (cursor, text) =
                    stream_snapshot(row.inference_id, row.attempt_id, call).await?;
                sequence = sequence.max(cursor);
                text
            }
            Some(call) => partial(db, call, row.inference_id).await?,
        },
    };
    let text = public_text(db, draft).await?;
    let mut messages = if row.has_tools {
        receipts::read(db, row.id).await?
    } else {
        Vec::new()
    };
    let mut tools_used = Vec::new();
    receipts::include_names(&mut tools_used, &messages);
    if !text.is_empty() || (finished && messages.is_empty()) {
        let mut message = AIMessage::text(
            text.clone(),
            format!("conversation:{}:{}", row.id, row.attempt_count),
        );
        message.stream_mode = StreamMode::Snapshot;
        message.stream_complete = Some(finished);
        messages.push(message);
    }
    Ok(Some(Runtime {
        streaming,
        updates,
        round_id: row.id,
        kind: if finished { "finished" } else { "snapshot" },
        sequence,
        attempt: row.attempt_count,
        topic_id: row.topic_id,
        message: None,
        result: AIResult {
            prompt: String::new(),
            system_prompt: String::new(),
            messages,
            result: text,
            execution_time: number(row.execution_time.as_ref()),
            structured_output: None,
            cost: number(row.cost.as_ref()),
            usage: Default::default(),
            tools_used,
            metadata: Default::default(),
            success,
        },
        success,
    }))
}

#[derive(FromRow)]
struct Fragment {
    stream_id: Option<String>,
    snapshot: bool,
    text: String,
}

/// Read a bounded prefix of the same public frames used by live subscribers.
/// A new physical call supersedes any provisional text from an earlier one.
async fn stream_snapshot(
    inference: Uuid,
    attempt: Uuid,
    call: Uuid,
) -> Result<(i32, String), sqlx::Error> {
    let unavailable = |_| sqlx::Error::Protocol("Conversation stream is unavailable".into());
    let through = stream::highwater(inference, attempt)
        .await
        .map_err(unavailable)?;
    let mut after = 0;
    let mut draft = Draft::default();
    while after < through {
        let page = stream::read(inference, attempt, after)
            .await
            .map_err(unavailable)?;
        if page.is_empty() {
            break;
        }
        for frame in page {
            if frame.sequence > through {
                break;
            }
            after = frame.sequence;
            if frame.call == call {
                draft.push(Fragment {
                    stream_id: frame.message.stream_id,
                    snapshot: frame.message.stream_mode == StreamMode::Snapshot,
                    text: frame.message.content,
                });
            }
        }
    }
    Ok((through.try_into().unwrap_or(i32::MAX), draft.finish()))
}

async fn partial(db: &mut Tx<'_>, call: Uuid, inference: Uuid) -> Result<String, sqlx::Error> {
    use futures_util::TryStreamExt;
    let mut fragments = sqlx::query_as::<_, Fragment>(
        "SELECT e.payload#>>'{message,stream_id}' AS stream_id,
                COALESCE(e.payload#>>'{message,stream_mode}'='snapshot',false) AS snapshot,
                e.payload#>>'{message,content}' AS text
         FROM public.llm_call_events e
         WHERE e.call_id=$1 AND e.inference_id=$2 AND e.inference_sequence IS NOT NULL
           AND e.payload->>'kind'='message' AND e.payload#>>'{message,type}'='text'
           AND jsonb_typeof(e.payload#>'{message,content}')='string'
         ORDER BY e.inference_sequence",
    )
    .bind(call)
    .bind(inference)
    .fetch(&mut **db);
    let mut draft = Draft::default();
    while let Some(fragment) = fragments.try_next().await? {
        draft.push(fragment);
    }
    Ok(draft.finish())
}

// Keep one current value per stream. Repeated snapshots replace their
// predecessor, even when the update arrives on a later page.
#[derive(Default)]
struct Draft {
    blocks: Vec<String>,
    positions: HashMap<Option<String>, usize>,
}

impl Draft {
    fn push(&mut self, fragment: Fragment) {
        let position = self.positions.entry(fragment.stream_id).or_insert_with(|| {
            self.blocks.push(String::new());
            self.blocks.len() - 1
        });
        let block = &mut self.blocks[*position];
        if fragment.snapshot {
            *block = fragment.text;
        } else {
            block.push_str(&fragment.text);
        }
    }

    fn finish(self) -> String {
        self.blocks.concat()
    }
}

fn number(value: Option<&Value>) -> f64 {
    value
        .and_then(Value::as_f64)
        .filter(|number| number.is_finite() && *number >= 0.0)
        .unwrap_or_default()
}

async fn public_text(db: &mut Tx<'_>, value: String) -> Result<String, sqlx::Error> {
    if value.is_empty() {
        return Ok(value);
    }
    sqlx::query_scalar("SELECT regexp_replace($1, $2, '\\1\\2[redacted]', 'gi')")
        .bind(value)
        .bind(INLINE_SECRET)
        .fetch_one(&mut **db)
        .await
}

#[test]
fn runtime_replays_late_snapshots_and_all_delta_blocks() {
    let mut draft = Draft::default();
    for index in 0..513 {
        draft.push(Fragment {
            stream_id: Some(index.to_string()),
            snapshot: false,
            text: "é".repeat(1024),
        });
    }
    draft.push(Fragment {
        stream_id: Some("0".into()),
        snapshot: true,
        text: "Updated".into(),
    });
    draft.push(Fragment {
        stream_id: Some("512".into()),
        snapshot: false,
        text: "終".into(),
    });
    assert_eq!(
        draft.finish(),
        format!("Updated{}終", "é".repeat(512 * 1024))
    );
}

/// Publish only a change hint for a committed round. The HTTP activity reader
/// remains the source for progress and for the content of private traces.
pub(crate) async fn notify(
    db: &mut sqlx::PgConnection,
    room: Uuid,
    round: Uuid,
) -> Result<(), sqlx::Error> {
    let target = Some(format!("ChatRoom:{room}"));
    let data = json!({"room_id":room, "round_id":round});
    crate::core::websocket::notify_batch(
        db,
        vec![
            ("chat.activity", target.clone(), data.clone()),
            ("chat.personal_activity", target, data),
        ],
    )
    .await
}

/// Resolve exact Document references in the loaded Chat window. The caller
/// must still apply current Document rights to every returned identifier.
pub(crate) fn room_documents_sql() -> String {
    include_str!("activity/room_documents.sql").replace(
        "/* room tree */",
        &crate::app::work::room_tree_sql().replace("$2", "$8"),
    )
}

/// Older file-backed rounds and large sets have no inline document index.
/// Resolve their evidence inside the authorized room snapshot. The Document
/// query still checks each candidate's live ACL before pagination.
pub(crate) async fn unindexed_documents(
    db: &mut Tx<'_>,
    room: Uuid,
    anchor: Uuid,
    agent: i32,
    key: Option<&crate::core::params::crypto::Encryption>,
) -> Result<HashMap<Uuid, DateTime<Utc>>, sqlx::Error> {
    use super::{
        execution::{directory, projection},
        inference::RoundClaim,
    };

    #[derive(FromRow)]
    struct Evidence {
        round: Uuid,
        attempt: Uuid,
        lease: Uuid,
        requester: i32,
        proof: Option<Value>,
        outcome: Value,
        activity: DateTime<Utc>,
    }

    // Only the compact reference and sealed receipt are needed for native
    // calls. A truncated tool preview cannot exclude a later Document tool.
    let query = format!(
        "WITH visible AS ({ROOM_ROUNDS})
         SELECT r.id AS round,a.id AS attempt,a.lease_token AS lease,
                r.requester_user_id AS requester,a.inference_admission->'native_directory' AS proof,
                r.execution_result AS outcome,coalesce(r.finished_at,r.created_at) AS activity
         FROM visible v JOIN public.conversation_rounds r ON r.id=v.id
         JOIN public.conversation_round_attempts a ON a.round_id=r.id AND a.attempt_number=r.attempt_count
         WHERE r.status='SUCCEEDED' AND r.delivery_state='DELIVERED' AND a.status='SUCCESS'
           AND r.requester_user_id IS NOT NULL AND r.execution_result->'success'='true'::jsonb
           AND r.execution_result#>'{{native_result,inference}}'=to_jsonb(a.id)
           AND r.execution_result#>'{{native_result,document_ids}}' IS NULL
           AND r.execution_result#>'{{native_result,external_reply}}' IS NULL
           AND (r.execution_result#>'{{native_result,tool_preview}}'='true'::jsonb OR EXISTS (
                SELECT FROM jsonb_array_elements_text(r.execution_result->'tools_used') AS t(name)
                WHERE starts_with(name,'document_') OR starts_with(name,'file_')
           ))
           AND ($3::uuid IS NULL OR r.id>$3)
         ORDER BY r.id LIMIT 32"
    );
    let invalid = || sqlx::Error::Protocol("Invalid conversation document references".into());
    let mut ids = HashMap::<Uuid, DateTime<Utc>>::new();
    let mut cursor: Option<Uuid> = None;
    loop {
        let rows = sqlx::query_as::<_, Evidence>(&query)
            .bind(room)
            .bind(anchor)
            .bind(cursor)
            .fetch_all(&mut **db)
            .await?;
        let last = rows.len() < 32;
        for mut row in rows {
            cursor = Some(row.round);
            let reads = if let Some(proof) = row.proof {
                let record = directory::sealed_record(row.attempt, &proof)
                    .await
                    .map_err(|_| invalid())?;
                let text = key.ok_or_else(invalid)?.decrypt(&record).map_err(|_| invalid())?;
                let directory::Directory(claim, user, reads, _): directory::Directory<RoundClaim> =
                    serde_json::from_str(&text).map_err(|_| invalid())?;
                if claim.round_id != row.round
                    || claim.attempt_id != row.attempt
                    || claim.lease_token != row.lease
                    || claim.agent_id != agent
                    || user != row.requester
                {
                    return Err(invalid());
                }
                reads
            } else {
                Vec::new()
            };
            let documents = if reads.is_empty() {
                projection::hydrate(db, row.round, &mut row.outcome).await?;
                let result = serde_json::from_value(row.outcome).map_err(|_| invalid())?;
                projection::transcript_documents(&result)
            } else {
                projection::receipt_documents(&reads)
            };
            for id in documents {
                let latest = ids.entry(id).or_insert(row.activity);
                *latest = (*latest).max(row.activity);
            }
        }
        if last {
            return Ok(ids);
        }
    }
}
