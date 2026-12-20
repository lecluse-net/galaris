use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::Value;
use sqlx::{FromRow, PgConnection, Postgres, QueryBuilder};
use uuid::Uuid;

use crate::app::llm::voice_turn_call_counts;

#[derive(Default)]
pub(super) struct Filters {
    pub owner: Option<i32>,
    pub agent_id: Option<i32>,
    pub status: Option<&'static str>,
    pub active: Option<bool>,
    pub transport: Option<String>,
    pub topic_id: Option<Uuid>,
    pub date_from: Option<DateTime<Utc>>,
    pub date_until: Option<DateTime<Utc>>,
    pub search: Option<String>,
}

#[derive(Serialize, FromRow)]
struct Session {
    id: Uuid,
    agent_id: i32,
    agent_name: Option<String>,
    agent_code: String,
    caller_name: Option<String>,
    connection_id: i32,
    transport_kind: String,
    room_id: String,
    language: String,
    status: String,
    started_at: DateTime<Utc>,
    finished_at: Option<DateTime<Utc>>,
    error: Option<String>,
}

#[derive(Serialize)]
pub(super) struct Conversation {
    #[serde(flatten)]
    session: Session,
    topic_id: Option<Uuid>,
    duration: f64,
    turn_count: usize,
    interrupted_count: usize,
    failed_count: usize,
    turns: Vec<Turn>,
}

#[derive(Serialize, FromRow)]
struct Turn {
    #[serde(skip)]
    session_id: Uuid,
    id: Uuid,
    sequence: i32,
    run_id: Uuid,
    source_turn_id: Option<Uuid>,
    resolved_by_turn_id: Option<Uuid>,
    topic_id: Option<Uuid>,
    transcript: Option<String>,
    effective_objective: Option<String>,
    assistant_response: Option<String>,
    status: String,
    error: Option<String>,
    started_at: DateTime<Utc>,
    first_text_at: Option<DateTime<Utc>>,
    first_audio_at: Option<DateTime<Utc>>,
    interrupted_at: Option<DateTime<Utc>>,
    completed_at: Option<DateTime<Utc>>,
    #[serde(skip)]
    execution_result: Option<Value>,
    #[sqlx(skip)]
    llm_call_count: i64,
}

#[derive(Serialize)]
pub(super) struct TurnDetail {
    #[serde(flatten)]
    turn: Turn,
    pub(super) session_id: Uuid,
    pub(super) agent_id: i32,
    agent_name: Option<String>,
    caller_name: Option<String>,
    connection_id: i32,
    transport_kind: String,
    room_id: String,
    language: String,
    execution_result: Option<Value>,
}

#[derive(Serialize, FromRow)]
struct Overview {
    #[serde(skip)]
    total: i64,
    active: i64,
    completed: i64,
    cancelled: i64,
    errors: i64,
}

#[derive(Serialize)]
pub(super) struct Page {
    items: Vec<Conversation>,
    total: i64,
    page: i64,
    page_size: i64,
    summary: Overview,
}

#[derive(Serialize, FromRow)]
pub(super) struct Deletion {
    turn_id: Uuid,
    agent_id: i32,
    pub(super) status: String,
    last_error: Option<String>,
}

pub(super) async fn deletion(
    db: &mut PgConnection,
    owner: Option<i32>,
    id: Uuid,
) -> Result<Option<Deletion>, sqlx::Error> {
    // The request survives physical removal of the round. Its recorded agent
    // determines access, even if the connection has since been reassigned.
    sqlx::query_as(
        "SELECT d.id AS turn_id, d.agent_id, d.status, d.last_error
         FROM public.voice_turn_deletions d
         JOIN public.agents a ON a.id=d.agent_id
         WHERE d.id=$1 AND ($2::integer IS NULL OR (a.deleted_at IS NULL AND a.user_id=$2))",
    )
    .bind(id)
    .bind(owner)
    .fetch_optional(db)
    .await
}

fn visible<'a>(owner: Option<i32>) -> QueryBuilder<'a, Postgres> {
    let mut query = QueryBuilder::new(
        "WITH visible AS (
           SELECT s.id, s.started_at, s.finished_at, s.error, s.status, r.id AS messenger_room_id,
                  c.id AS connection_id, r.external_id AS room_id, r.label AS room_label,
                  p.id AS service_id, p.code AS transport_kind, a.id AS agent_id, a.code AS agent_code,
                  NULLIF(btrim(concat_ws(' ', a.first_name, a.last_name)), '') AS agent_name,
                  'fr'::text AS language
           FROM public.voice_sessions s
           JOIN public.messenger_rooms r ON r.id=s.messenger_room_id
           JOIN public.connections c ON c.id=r.connection_id
           JOIN public.services p ON p.id=c.service_id
           JOIN public.agents a ON a.id=c.agent_id
           WHERE TRUE",
    );
    // History retains the room/account even when disabled. A former manager
    // does not retain access merely because a call was recorded in the past.
    if let Some(owner) = owner {
        query
            .push(" AND a.deleted_at IS NULL AND a.user_id=")
            .push_bind(owner);
    }
    query
}

fn matching(filters: &Filters) -> QueryBuilder<'_, Postgres> {
    let mut query = visible(filters.owner);
    query.push(" AND s.deleted_at IS NULL");
    if let Some(agent_id) = filters.agent_id {
        query.push(" AND a.id=").push_bind(agent_id);
    }
    if let Some(transport) = &filters.transport {
        query.push(" AND p.code=").push_bind(transport);
    }
    if let Some(topic_id) = filters.topic_id {
        query
            .push(
                " AND EXISTS (SELECT FROM public.conversation_rounds t
                         WHERE t.voice_session_id=s.id AND t.topic_id=",
            )
            .push_bind(topic_id)
            .push(")");
    }
    if let Some(date_from) = filters.date_from {
        query.push(" AND s.started_at >= ").push_bind(date_from);
    }
    if let Some(date_until) = filters.date_until {
        query.push(" AND s.started_at < ").push_bind(date_until);
    }
    if let Some(search) = &filters.search {
        let pattern = format!("%{search}%");
        query.push(" AND EXISTS (SELECT FROM (VALUES (").push_bind(pattern).push("::text)) AS find(pattern)
               WHERE r.external_id ILIKE find.pattern OR r.label ILIKE find.pattern
                  OR p.code ILIKE find.pattern OR a.first_name ILIKE find.pattern
                  OR a.last_name ILIKE find.pattern OR a.code ILIKE find.pattern
                  OR EXISTS (SELECT FROM public.messenger_room_users ru
                             JOIN public.messenger_users u ON u.id=ru.user_id AND u.service_id=p.id
                             WHERE ru.room_id=r.id AND u.deleted_at IS NULL
                               AND (u.display_name ILIKE find.pattern OR u.external_id ILIKE find.pattern))
                  OR EXISTS (SELECT FROM public.conversation_rounds t
                             JOIN public.conversation_round_messages l ON l.round_id=t.id
                             JOIN public.messenger_messages m ON m.id=l.message_id AND m.connection_id=c.id
                             WHERE t.voice_session_id=s.id AND m.deleted_at IS NULL AND m.text ILIKE find.pattern))");
    }
    query.push(") ");
    query
}

fn status_conditions(query: &mut QueryBuilder<'_, Postgres>, filters: &Filters) {
    if let Some(status) = filters.status {
        query.push(" AND status=").push_bind(status);
    }
    if let Some(active) = filters.active {
        query.push(" AND (status='ACTIVE')=").push_bind(active);
    }
}

// Fetch names only on the already selected page. Inactive and archived remote
// identities are intentionally retained in historical calls.
const SELECT_SESSIONS: &str = "SELECT selected.*, caller.caller_name FROM selected
    LEFT JOIN LATERAL (
        SELECT string_agg(DISTINCT entry.name, ', ' ORDER BY entry.name) AS caller_name
        FROM public.messenger_room_users ru
        JOIN public.messenger_users u ON u.id=ru.user_id AND u.service_id=selected.service_id
        CROSS JOIN LATERAL (
            VALUES (NULLIF(btrim(coalesce(NULLIF(u.display_name,''), u.external_id)),''))
        ) entry(name)
        WHERE ru.room_id=selected.messenger_room_id AND u.agent_id IS DISTINCT FROM selected.agent_id
    ) caller ON TRUE
    ORDER BY selected.started_at DESC, selected.id DESC";

pub(super) async fn list(
    db: &mut PgConnection,
    filters: Filters,
    page: i64,
    page_size: i64,
) -> Result<Page, sqlx::Error> {
    let mut count_query = matching(&filters);
    count_query.push("SELECT count(*) FILTER (WHERE TRUE");
    status_conditions(&mut count_query, &filters);
    count_query.push(
        ") AS total,
          count(*) FILTER (WHERE status='ACTIVE') AS active,
          count(*) FILTER (WHERE status='COMPLETED') AS completed,
          count(*) FILTER (WHERE status='CANCELLED') AS cancelled,
          count(*) FILTER (WHERE status='ERROR') AS errors FROM visible",
    );
    let summary: Overview = count_query.build_query_as().fetch_one(&mut *db).await?;
    let offset = (page - 1).saturating_mul(page_size);
    if offset >= summary.total {
        return Ok(Page {
            items: Vec::new(),
            total: summary.total,
            page,
            page_size,
            summary,
        });
    }
    let mut rows = matching(&filters);
    rows.push(", selected AS (SELECT * FROM visible WHERE TRUE");
    status_conditions(&mut rows, &filters);
    rows.push(" ORDER BY started_at DESC, id DESC LIMIT ")
        .push_bind(page_size)
        .push(" OFFSET ")
        .push_bind(offset)
        .push(") ")
        .push(SELECT_SESSIONS);
    let sessions: Vec<Session> = rows.build_query_as().fetch_all(&mut *db).await?;
    Ok(Page {
        items: hydrate(db, sessions).await?,
        total: summary.total,
        page,
        page_size,
        summary,
    })
}

async fn selected_session(
    db: &mut PgConnection,
    owner: Option<i32>,
    id: Uuid,
    by_turn: bool,
) -> Result<Option<Session>, sqlx::Error> {
    let mut query = visible(owner);
    query.push(" AND s.id=");
    if by_turn {
        query
            .push("(SELECT t.voice_session_id FROM public.conversation_rounds t WHERE t.id=")
            .push_bind(id)
            .push(")");
    } else {
        query.push_bind(id);
    }
    query
        .push("), selected AS (SELECT * FROM visible) ")
        .push(SELECT_SESSIONS);
    query.build_query_as().fetch_optional(db).await
}

pub(super) async fn conversation(
    db: &mut PgConnection,
    owner: Option<i32>,
    id: Uuid,
) -> Result<Option<Conversation>, sqlx::Error> {
    let Some(session) = selected_session(db, owner, id, false).await? else {
        return Ok(None);
    };
    Ok(hydrate(db, vec![session]).await?.pop())
}

pub(super) async fn turn(
    db: &mut PgConnection,
    owner: Option<i32>,
    id: Uuid,
) -> Result<Option<TurnDetail>, sqlx::Error> {
    let Some(session) = selected_session(db, owner, id, true).await? else {
        return Ok(None);
    };
    let Some(mut turn) = read_turns(db, &[session.id], Some(id)).await?.pop() else {
        return Ok(None);
    };
    Ok(Some(TurnDetail {
        execution_result: turn.execution_result.take(),
        turn,
        session_id: session.id,
        agent_id: session.agent_id,
        agent_name: session.agent_name,
        caller_name: session.caller_name,
        connection_id: session.connection_id,
        transport_kind: session.transport_kind,
        room_id: session.room_id,
        language: session.language,
    }))
}

async fn read_turns(
    db: &mut PgConnection,
    sessions: &[Uuid],
    turn: Option<Uuid>,
) -> Result<Vec<Turn>, sqlx::Error> {
    let mut turns: Vec<Turn> = sqlx::query_as(include_str!("turns.sql"))
        .bind(sessions)
        .bind(turn)
        .fetch_all(&mut *db)
        .await?;
    if !turns.is_empty() {
        let ids: Vec<_> = turns.iter().map(|turn| turn.id).collect();
        let counts: BTreeMap<_, _> = voice_turn_call_counts(db, &ids)
            .await?
            .into_iter()
            .collect();
        for turn in &mut turns {
            turn.llm_call_count = counts.get(&turn.id).copied().unwrap_or_default();
        }
    }
    Ok(turns)
}

async fn hydrate(
    db: &mut PgConnection,
    sessions: Vec<Session>,
) -> Result<Vec<Conversation>, sqlx::Error> {
    if sessions.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<_> = sessions.iter().map(|session| session.id).collect();
    let mut by_session = BTreeMap::<Uuid, Vec<Turn>>::new();
    for turn in read_turns(db, &ids, None).await? {
        by_session.entry(turn.session_id).or_default().push(turn);
    }
    let now = Utc::now();
    Ok(sessions
        .into_iter()
        .map(|session| {
            let turns = by_session.remove(&session.id).unwrap_or_default();
            let duration = (session.finished_at.unwrap_or(now) - session.started_at)
                .num_microseconds()
                .unwrap_or(i64::MAX)
                .max(0) as f64
                / 1_000_000.0;
            Conversation {
                session,
                duration,
                topic_id: turns.iter().rev().find_map(|turn| turn.topic_id),
                turn_count: turns.len(),
                interrupted_count: turns
                    .iter()
                    .filter(|turn| turn.status == "INTERRUPTED")
                    .count(),
                failed_count: turns.iter().filter(|turn| turn.status == "FAILED").count(),
                turns,
            }
        })
        .collect())
}
