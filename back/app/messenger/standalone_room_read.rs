//! Read-only canonical text rooms and their persistent journal.
//!
//! Chat supplies the already-authorized principal and separately applies Agent
//! dialogue scope. Membership governs access here, not the current right to
//! contact the Agent. Every read uses the caller's single consistent snapshot.

use std::{collections::{HashMap, HashSet}, fmt::Write, sync::LazyLock};

use galaris_database::{Error, PgConnection, PgRow, Row, query, query_scalar};
use galaris_storage::{legacy_read::native_resource_id, managed_read::registered_names};
use regex::Regex;
use serde::Serialize;
use serde_json::{Value, json};

#[derive(Clone, Copy)]
pub enum Viewer {
    Human {
        id: i32,
        permission_decide: bool,
        mail_edit: bool,
    },
    Agent(i32),
}

impl Viewer {
    fn identity(self) -> i32 {
        match self {
            Self::Human { id, .. } | Self::Agent(id) => id,
        }
    }

    fn delegated(self) -> bool {
        matches!(self, Self::Agent(_))
    }

    fn recipient(self) -> Option<String> {
        match self {
            Self::Human { id, .. } => Some(format!("user:{id}")),
            Self::Agent(_) => None,
        }
    }

    fn may_answer(self, kind: &str) -> bool {
        let Self::Human { permission_decide, mail_edit, .. } = self else { return false };
        match kind {
            "remembered_permission" | "tool_action_authorization" => permission_decide,
            "mail_approval" => permission_decide && mail_edit,
            "process_human_activity" | "planner_clarification" | "goal_referrer_question"
            | "hermes_approval" | "topic_creation_approval" => true,
            // Legacy or optional handlers which have not been ported never
            // acquire authorization to answer via a persisted message.
            _ => false,
        }
    }
}

#[derive(Clone, Copy)]
pub struct Pagination {
    pub page: i64,
    pub page_size: i64,
}

impl Pagination {
    fn offset(self) -> i64 {
        (self.page - 1).saturating_mul(self.page_size)
    }
}

#[derive(Serialize)]
pub struct Page<T> {
    pub items: Vec<T>,
    pub total: i64,
    pub page: i64,
    pub page_size: i64,
}

#[derive(Serialize)]
pub struct MessagePage {
    #[serde(flatten)]
    page: Page<Message>,
    provider_history: bool,
    history_has_more: bool,
    history_next_cursor: Option<String>,
}

#[derive(Serialize)]
pub struct Member {
    id: String,
    external_id: String,
    display_name: String,
    avatar_url: Option<String>,
    galaris_user_id: Option<i32>,
    is_ai: bool,
    pub agent_id: Option<i32>,
    role: String,
    joined_at: Option<String>,
    muted: bool,
}

#[derive(Serialize)]
struct Attachment {
    id: String,
    uri: String,
    name: String,
    mime_type: String,
    size_bytes: Option<i64>,
    kind: String,
}

#[derive(Serialize)]
pub struct Message {
    id: String,
    external_id: String,
    room_id: String,
    direction: String,
    text: String,
    resource_uris: Vec<String>,
    deep_submission_id: Option<String>,
    mcp_presentations: Vec<Value>,
    topic_id: Option<String>,
    topic_overridden: bool,
    sender: Option<Member>,
    reply_to: Option<String>,
    files: Vec<Attachment>,
    status: String,
    created_at: String,
    is_mine: bool,
    interaction: Option<Value>,
    interaction_answer: Option<Value>,
}

#[derive(Serialize)]
pub struct Room {
    id: String,
    external_id: String,
    label: String,
    kind: String,
    conversation_type: String,
    topic_id: Option<String>,
    connection_id: i32,
    pub agent_id: i32,
    agent_name: String,
    agent_active: bool,
    source: Option<String>,
    messenger_label: &'static str,
    messenger_active: bool,
    pub writable: bool,
    role: String,
    muted: bool,
    unread_count: i64,
    pending_question_until: Option<String>,
    pending_question_without_deadline: bool,
    show_last_message: bool,
    archived: bool,
    last_message: Option<Message>,
    pub members: Vec<Member>,
}

pub enum Read<T> {
    Found(T),
    NotMember,
    BridgeRequired,
}

/// Global channel policy. Keep historical reads available when the channel is
/// disabled, but disallow new intake and new provider work.
pub async fn native_chat_globally_enabled(db: &mut PgConnection) -> Result<bool, Error> {
    Ok(configured_channels(db).await?.iter().any(|channel| channel == "internal"))
}

async fn configured_channels(db: &mut PgConnection) -> Result<Vec<String>, Error> {
    let value: Option<Option<String>> = query_scalar(
        "SELECT value FROM public.params WHERE name='MESSENGER_ENABLED_CHANNELS'"
    ).fetch_optional(db).await?;
    Ok(match value.flatten() {
        None => vec!["internal".to_owned()],
        Some(value) => serde_json::from_str::<Vec<Value>>(&value).unwrap_or_default()
            .into_iter().filter_map(|channel| channel.as_str().map(str::to_owned)).collect(),
    })
}

pub struct RoomList {
    pub pagination: Pagination,
    pub search: String,
    pub include_external: bool,
    pub include_archived: bool,
    pub recent_days: Option<i32>,
    pub unread_only: bool,
}

#[path = "standalone_inbox.rs"]
pub mod inbox;

#[path = "standalone_speech_read.rs"]
pub mod message_speech;

#[path = "standalone_preview_read.rs"]
pub mod message_previews;

// Exclude an output that exists in storage but has not been published against
// its committed Conversation round yet, including in last-message previews.
const VISIBLE: &str = "m.deleted_at IS NULL
    AND m.metadata->'conversation_output_pending' IS DISTINCT FROM 'true'::jsonb";

// Older native Voice rows can share a whole-second timestamp. Their journal
// positions still retain the order of the writes, unlike the random UUID.
// Remote bridges keep their previous ordering for identical provider times.
const NATIVE_TIME_TIE: &str = "CASE WHEN m.platform='internal' THEN m.journal_position END";

const JOURNAL_SENDER: &str =
    "CASE WHEN m.direction='inbound' THEN m.user_id ELSE m.metadata->>'sender_id' END";

macro_rules! chat_connection_channel {
    () => { r#"
        (CASE WHEN s.global_params->'chat.channel_enabled'->>'forced' = 'true'
                AND NULLIF(s.global_params->'chat.channel_enabled'->>'value', '') IS NOT NULL
              THEN s.global_params->'chat.channel_enabled'->>'value'
              ELSE COALESCE(
                (SELECT NULLIF(param_value, '') FROM public.connection_params
                 WHERE connection_id = c.id AND param_name = 'chat.channel_enabled'),
                NULLIF(s.global_params->'chat.channel_enabled'->>'value', ''),
                NULLIF(s.connection_schema->'params'->'chat.channel_enabled'->>'default', ''),
                'true')
         END)"# };
}

pub(super) const CHAT_CONNECTION_CHANNEL: &str = chat_connection_channel!();

const ROOM_ROWS: &str = concat!(r#"
    SELECT r.id, r.external_id, r.label, r.kind, r.conversation_type, r.topic_id,
        r.connection_id, r.updated_at, a.id AS agent_id,
        COALESCE(NULLIF(btrim(concat_ws(' ', a.first_name, a.last_name)), ''), a.code) AS agent_name,
        s.code AS service_code, c.active, ru.user_id, ru.archived, ru.muted, ru.role,
        ru.custom_label, ru.show_last_message, ru.read_through_position,
        "#, chat_connection_channel!(), r#" AS channel
      FROM public.messenger_rooms r
      JOIN public.connections c ON c.id=r.connection_id
      JOIN public.services s ON s.id=c.service_id
      JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL
      JOIN public.messenger_room_users ru ON ru.room_id=r.id
      JOIN public.messenger_users u ON u.id=ru.user_id AND u.deleted_at IS NULL
     WHERE r.deleted_at IS NULL
       AND CASE WHEN $2 THEN u.is_ai AND u.agent_id=$1
            ELSE u.galaris_user_id=$1 OR (s.code='chat' AND u.external_id='user:' || $1::int::text)
           END
"#);

const DETAILS: &str = r#"
    SELECT v.id::text, v.external_id, v.kind, v.conversation_type, v.topic_id::text,
           v.connection_id, v.agent_id, v.agent_name, v.service_code,
           v.archived, v.muted, v.role, v.show_last_message, v.user_id::text,
           COALESCE(NULLIF(v.custom_label, ''), v.label) AS label,
           latest.id::text AS preview_id,
"#;

const TRANSPORT_ACTIVE: &str = "(v.active AND lower(v.channel) IN ('true', '1'))";
const EXPECTED_AGENT: &str = r#"
    (SELECT count(*)=1 AND min(au.agent_id)=v.agent_id
       FROM public.messenger_room_users aur
       JOIN public.messenger_users au ON au.id=aur.user_id AND au.deleted_at IS NULL
      WHERE aur.room_id=v.id AND au.is_ai)
"#;
const UNREAD: &str = r#"
           (SELECT count(*) FROM public.messenger_messages m
             WHERE m.messenger_room_id=v.id AND NOT v.archived AND m.counts_as_unread
               AND m.journal_position>COALESCE(v.read_through_position, 0)
               AND m.sender_messenger_user_id IS DISTINCT FROM v.user_id
"#;

fn details() -> String {
    format!(
        "{DETAILS} {TRANSPORT_ACTIVE} AS transport_active, {EXPECTED_AGENT} AS one_expected_agent,
         {UNREAD} AND {VISIBLE}) AS unread_count
         FROM visible_rooms v
         LEFT JOIN LATERAL (
            SELECT m.id, m.created_at FROM public.messenger_messages m
            WHERE m.messenger_room_id=v.id AND {VISIBLE}
            ORDER BY m.created_at DESC, {NATIVE_TIME_TIE} DESC, m.id DESC LIMIT 1
         ) latest ON true"
    )
}

const LIST_MEMBERSHIP_FILTER: &str = "
    AND r.conversation_type='text' AND s.code <> 'mail' AND ($3 OR s.code='chat')
    AND ($4 OR NOT ru.archived)";

/// The connection agents present in this viewer's text journal. A personal
/// member keeps history even after losing the right to start a new dialogue.
pub async fn room_agent_ids(
    db: &mut PgConnection,
    viewer: Viewer,
    filters: &RoomList,
) -> Result<Vec<i32>, Error> {
    let sql = format!(
        "SELECT DISTINCT visible.agent_id FROM ({ROOM_ROWS} {LIST_MEMBERSHIP_FILTER}) visible",
    );
    query_scalar(&sql)
        .bind(viewer.identity())
        .bind(viewer.delegated())
        .bind(filters.include_external && !filters.unread_only)
        .bind(filters.include_archived && !filters.unread_only)
        .fetch_all(db)
        .await
}

pub async fn list(
    db: &mut PgConnection,
    viewer: Viewer,
    filters: RoomList,
    chat_enabled: bool,
    allowed_agents: Option<&[i32]>,
) -> Result<Read<Page<Room>>, Error> {
    let cte = format!(
        "WITH visible_rooms AS (
            {ROOM_ROWS} {LIST_MEMBERSHIP_FILTER}
            AND ($5::text IS NULL OR COALESCE(ru.custom_label, r.label) ILIKE $5)
            AND ($8::int[] IS NULL OR a.id=ANY($8))
        ), filtered AS (
            {}
        WHERE ($6::int IS NULL OR latest.created_at >= now() - make_interval(days => $6))
        )
        ",
        details(),
    );
    let search = filters.search.trim();
    let pattern = (!search.is_empty()).then(|| format!("%{search}%"));
    let all = format!(
        "{cte} SELECT count(*) AS total, COALESCE(bool_or(service_code <> 'chat'), false) AS external
         FROM filtered WHERE NOT $7 OR (service_code='chat' AND unread_count>0)"
    );
    let result = query(&all)
        .bind(viewer.identity())
        .bind(viewer.delegated())
        .bind(filters.include_external && !filters.unread_only)
        .bind(filters.include_archived && !filters.unread_only)
        .bind(&pattern)
        .bind(filters.recent_days)
        .bind(filters.unread_only)
        .bind(allowed_agents)
        .fetch_one(&mut *db)
        .await?;
    let total: i64 = result.try_get("total")?;
    if result.try_get::<bool, _>("external")? {
        return Ok(Read::BridgeRequired);
    }
    let rows = format!(
        "{cte} SELECT f.* FROM filtered f JOIN visible_rooms v ON v.id::text=f.id AND v.user_id::text=f.user_id
         LEFT JOIN public.messenger_messages p ON p.id::text=f.preview_id
         WHERE (NOT $7 OR (f.service_code='chat' AND f.unread_count>0))
         ORDER BY CASE WHEN $6::int IS NULL THEN v.updated_at ELSE p.created_at END DESC, v.id DESC
         LIMIT $9 OFFSET $10"
    );
    let page = filters.pagination;
    let rows = query(&rows)
        .bind(viewer.identity())
        .bind(viewer.delegated())
        .bind(filters.include_external && !filters.unread_only)
        .bind(filters.include_archived && !filters.unread_only)
        .bind(&pattern)
        .bind(filters.recent_days)
        .bind(filters.unread_only)
        .bind(allowed_agents)
        .bind(page.page_size)
        .bind(page.offset())
        .fetch_all(&mut *db)
        .await?;
    let pending = deadlines(db, &rows, viewer, chat_enabled).await?;
    let previews = rows
        .iter()
        .map(|row| row.try_get::<Option<String>, _>("preview_id"))
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .flatten()
        .collect::<Vec<_>>();
    let mut messages: HashMap<_, _> = project_messages(db, &previews, None)
        .await?
        .into_iter()
        .map(|message| (message.id.clone(), message))
        .collect();
    let items = rows
        .into_iter()
        .map(|row| {
            let preview = row.try_get::<Option<String>, _>("preview_id")?;
            room_from_row(row, Vec::new(), preview.and_then(|id| messages.remove(&id)), &pending, chat_enabled)
        })
        .collect::<Result<Vec<_>, Error>>()?;
    Ok(Read::Found(Page { items, total, page: page.page, page_size: page.page_size }))
}

async fn membership(
    db: &mut PgConnection,
    viewer: Viewer,
    room: &str,
) -> Result<Option<PgRow>, Error> {
    let sql = format!("WITH visible_rooms AS ({ROOM_ROWS} AND r.conversation_type='text' AND r.id=$3::text::uuid) {}", details());
    query(&sql)
        .bind(viewer.identity())
        .bind(viewer.delegated())
        .bind(room)
        .fetch_optional(db)
        .await
}

/// Access proof for consumers of the canonical room, without hydrating any
/// message or calling the bridge. Old membership retains historical access.
pub async fn can_read_room(
    db: &mut PgConnection,
    viewer: Viewer,
    room: &str,
) -> Result<bool, Error> {
    Ok(text_room_service(db, viewer, room).await?.is_some())
}

/// Read only the service identity of this authorized text room. A consumer
/// with no external transport never mistakes bridge history for native Chat.
pub async fn text_room_service(
    db: &mut PgConnection,
    viewer: Viewer,
    room: &str,
) -> Result<Option<String>, Error> {
    query_scalar(&format!("SELECT service_code FROM
        ({ROOM_ROWS} AND r.conversation_type='text' AND r.id=$3::text::uuid) AS authorized"))
        .bind(viewer.identity())
        .bind(viewer.delegated())
        .bind(room)
        .fetch_optional(db)
        .await
}

/// Find and lock the canonical membership for a read-marker update. Locking
/// the same relation as the legacy writer serializes concurrent markers and
/// does not accept a membership deleted while the statement was waiting.
pub async fn lock_text_room_member(
    db: &mut PgConnection,
    viewer: Viewer,
    room: &str,
) -> Result<Option<(String, String)>, Error> {
    let rows = query(&format!(
        "SELECT service_code, user_id::text AS member_id FROM
         ({ROOM_ROWS} AND r.conversation_type='text' AND r.id=$3::text::uuid FOR UPDATE OF ru) AS authorized"
    )).bind(viewer.identity()).bind(viewer.delegated()).bind(room).fetch_all(db).await?;
    let mut rows = rows.into_iter();
    let member = rows.next();
    if rows.next().is_some() {
        return Err(Error::Protocol("Ambiguous canonical text room membership".into()));
    }
    member.map(|row| Ok((row.try_get("service_code")?, row.try_get("member_id")?))).transpose()
}

pub struct NativeOwner {
    pub agent_id: i32,
    pub connection_id: i32,
    pub external_id: String,
    pub available: bool,
}

/// Match the native owner's direct room on the exact historical Chat identity.
/// This deliberately does not require the room to be of type text. Callers
/// supply the authenticated human and use their own privilege/transaction.
pub async fn native_owner(
    db: &mut PgConnection,
    user: i32,
    room: &str,
) -> Result<Option<NativeOwner>, Error> {
    query(&format!(
        "WITH visible_rooms AS ({ROOM_ROWS}
          AND r.id=$3::text::uuid AND s.code='chat' AND r.kind='direct'
          AND u.external_id='user:' || $1::int::text AND ru.role='owner')
         SELECT v.agent_id, v.connection_id, v.external_id,
           COALESCE({TRANSPORT_ACTIVE} AND {EXPECTED_AGENT}, false) AS available
           FROM visible_rooms v"
    ))
    .bind(user)
    .bind(false)
    .bind(room)
    .try_map(|row| Ok(NativeOwner {
        agent_id: row.try_get("agent_id")?,
        connection_id: row.try_get("connection_id")?,
        external_id: row.try_get("external_id")?,
        available: row.try_get("available")?,
    }))
    .fetch_optional(db)
    .await
}

/// Filter exact message IDs belonging to an already-authorized room. No caller
/// should expose round links to a foreign, removed or unpublished message.
pub async fn visible_room_message_ids(
    db: &mut PgConnection,
    room: &str,
    ids: &[String],
) -> Result<HashSet<String>, Error> {
    if ids.is_empty() {
        return Ok(HashSet::new());
    }
    query_scalar(&format!(
        "SELECT m.id::text FROM public.messenger_messages m
         WHERE m.messenger_room_id=$1::text::uuid AND m.id=ANY($2::text[]::uuid[]) AND {VISIBLE}"
    ))
    .bind(room)
    .bind(ids)
    .fetch_all(db)
    .await
    .map(|messages| messages.into_iter().collect())
}

pub async fn room(
    db: &mut PgConnection,
    viewer: Viewer,
    room: &str,
    chat_enabled: bool,
) -> Result<Read<Room>, Error> {
    let Some(row) = membership(db, viewer, room).await? else {
        return Ok(Read::NotMember);
    };
    if row.try_get::<String, _>("service_code")? != "chat" {
        return Ok(Read::BridgeRequired);
    }
    let pending = deadlines(db, std::slice::from_ref(&row), viewer, chat_enabled).await?;
    let members = members(db, room, row.try_get("user_id")?, row.try_get("agent_id")?).await?;
    let preview = row.try_get::<Option<String>, _>("preview_id")?;
    let message = if let Some(id) = preview {
        project_messages(db, &[id], None).await?.pop()
    } else {
        None
    };
    Ok(Read::Found(room_from_row(row, members, message, &pending, chat_enabled)?))
}

fn room_from_row(
    row: PgRow,
    members: Vec<Member>,
    last_message: Option<Message>,
    deadlines: &HashMap<String, Option<String>>,
    chat_enabled: bool,
) -> Result<Room, Error> {
    let role: String = row.try_get("role")?;
    let active: bool = row.try_get("transport_active")?;
    let writable = active && role == "owner" && row.try_get::<Option<bool>, _>("one_expected_agent")?.unwrap_or(false);
    let id: String = row.try_get("id")?;
    let pending = deadlines.get(&id);
    Ok(Room {
        id,
        external_id: row.try_get("external_id")?,
        label: row.try_get("label")?,
        kind: row.try_get("kind")?,
        conversation_type: row.try_get("conversation_type")?,
        topic_id: row.try_get("topic_id")?,
        connection_id: row.try_get("connection_id")?,
        agent_id: row.try_get("agent_id")?,
        agent_name: row.try_get("agent_name")?,
        agent_active: writable,
        source: None,
        messenger_label: "Chat",
        messenger_active: chat_enabled && active,
        writable,
        role,
        muted: row.try_get("muted")?,
        unread_count: row.try_get("unread_count")?,
        pending_question_until: pending.cloned().flatten(),
        pending_question_without_deadline: pending.is_some_and(Option::is_none),
        show_last_message: row.try_get("show_last_message")?,
        archived: row.try_get("archived")?,
        last_message,
        members,
    })
}

const ACCOUNT: &str = r#"CASE WHEN NOT u.is_ai THEN COALESCE(u.galaris_user_id,
    CASE WHEN u.external_id ~ '^user:[1-9][0-9]{0,9}$' THEN
      CASE WHEN substring(u.external_id,6)::bigint <= 2147483647
           THEN substring(u.external_id,6)::int END
    END) END"#;

const MEMBER: &str = r#"
    u.id::text AS member_id, u.external_id AS member_external_id,
    COALESCE(NULLIF(u.display_name,''),u.external_id) AS display_name,
    u.is_ai, u.agent_id AS member_agent_id, account.id AS galaris_user_id,
    CASE WHEN account.avatar_mime_type IS NOT NULL THEN '/api/auth/avatars/' || account.avatar_key END AS avatar_url,
    COALESCE(ru.role,'member') AS member_role, COALESCE(ru.muted,false) AS member_muted,
    to_char(ru.joined_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"Z"') AS joined_at
"#;

fn member(row: &PgRow) -> Result<Option<Member>, Error> {
    let Some(id) = row.try_get::<Option<String>, _>("member_id")? else {
        return Ok(None);
    };
    let joined: Option<String> = row.try_get("joined_at")?;
    Ok(Some(Member {
        id,
        external_id: row.try_get("member_external_id")?,
        display_name: row.try_get("display_name")?,
        avatar_url: row.try_get("avatar_url")?,
        galaris_user_id: row.try_get("galaris_user_id")?,
        is_ai: row.try_get("is_ai")?,
        agent_id: row.try_get("member_agent_id")?,
        role: row.try_get("member_role")?,
        joined_at: joined.map(|value| value.replace(".000000Z", "Z")),
        muted: row.try_get("member_muted")?,
    }))
}

async fn members(db: &mut PgConnection, room: &str, user: String, agent: i32) -> Result<Vec<Member>, Error> {
    let sql = format!(
        "SELECT {MEMBER} FROM public.messenger_room_users ru
         JOIN public.messenger_users u ON u.id=ru.user_id AND u.deleted_at IS NULL
         LEFT JOIN public.users account ON account.id=({ACCOUNT})
         WHERE ru.room_id=$1::text::uuid
           AND (ru.user_id=$2::text::uuid OR (u.is_ai AND u.agent_id=$3))
         ORDER BY ru.joined_at, u.display_name"
    );
    let rows = query(&sql).bind(room).bind(user).bind(agent).fetch_all(db).await?;
    Ok(rows.iter().map(member).collect::<Result<Vec<_>, _>>()?.into_iter().flatten().collect())
}

pub async fn messages(
    db: &mut PgConnection,
    viewer: Viewer,
    room: &str,
    page: Pagination,
) -> Result<Read<MessagePage>, Error> {
    let Some(row) = membership(db, viewer, room).await? else {
        return Ok(Read::NotMember);
    };
    if row.try_get::<String, _>("service_code")? != "chat" {
        return Ok(Read::BridgeRequired);
    }
    let total: i64 = query_scalar(&format!(
        "SELECT count(*) FROM public.messenger_messages m WHERE m.messenger_room_id=$1::text::uuid AND {VISIBLE}"
    )).bind(room).fetch_one(&mut *db).await?;
    let ids: Vec<String> = query_scalar(&format!(
        "SELECT m.id::text FROM public.messenger_messages m WHERE m.messenger_room_id=$1::text::uuid AND {VISIBLE}
         ORDER BY m.created_at DESC, {NATIVE_TIME_TIE} DESC, m.id DESC LIMIT $2 OFFSET $3"
    )).bind(room).bind(page.page_size).bind(page.offset()).fetch_all(&mut *db).await?;
    let items = project_messages(db, &ids, Some(viewer)).await?;
    Ok(Read::Found(MessagePage {
        page: Page { items, total, page: page.page, page_size: page.page_size },
        provider_history: false,
        history_has_more: false,
        history_next_cursor: None,
    }))
}

fn visible_text(text: &str) -> String {
    static DIRECTIVE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)(^|[^\w])@(?:task|eff(?:ort)?)\b[ \t]*").unwrap());
    // Repeat only when adjacent directives shared a consumed boundary.
    let mut previous = text.to_owned();
    loop {
        let next = DIRECTIVE.replace_all(&previous, "${1}");
        if next == previous {
            return next.trim().to_owned();
        }
        previous = next.into_owned();
    }
}

fn locator(value: &str) -> String {
    let mut encoded = String::new();
    for byte in value.trim().bytes() {
        if byte.is_ascii_alphanumeric() || b"!$&'()*+,-.;=@_~:".contains(&byte) {
            encoded.push(char::from(byte));
        } else {
            let _ = write!(encoded, "%{byte:02X}");
        }
    }
    encoded
}

/// Public, bounded Message presentation metadata. Never serialize the raw
/// checkpoint or any other keys that a provider supplied alongside a table.
fn presentations(raw: &Value) -> Vec<Value> {
    fn label(value: &Value, min: usize, max: usize) -> Option<&str> {
        value.as_str().filter(|value| (min..=max).contains(&value.chars().count()))
    }

    fn one(value: &Value) -> Option<Value> {
        let id = native_resource_id(value["id"].as_str()?).ok()?;
        let table = value["table"].as_object()?;
        if table.len() != 3 {
            return None;
        }
        let title = label(table.get("title")?, 1, 200)?;
        let columns = table.get("columns")?.as_array()?;
        let rows = table.get("rows")?.as_array()?;
        if !(1..=16).contains(&columns.len())
            || !columns.iter().all(|value| label(value, 1, 200).is_some())
            || rows.len() > 100
            || !rows.iter().all(|row| row.as_array().is_some_and(|cells| {
                cells.len() == columns.len() && cells.iter().all(|cell| {
                    cell.is_null() || cell.is_boolean() || cell.is_number() || label(cell, 0, 1000).is_some()
                })
            }))
        {
            return None;
        }
        let table = json!({"title": title, "columns": columns, "rows": rows});
        if serde_json::to_vec(&table).ok()?.len() > 64_000 {
            return None;
        }
        let uri = match &value["resource_uri"] {
            Value::Null => None,
            value => Some(label(value, 0, 1000)?),
        };
        Some(json!({
            "id": id, "source": label(&value["source"], 0, 200)?,
            "connection_id": value["connection_id"].as_i64()?,
            "service_id": value["service_id"].as_i64()?,
            "tool_name": label(&value["tool_name"], 0, 255)?,
            "resource_uri": uri, "table": table,
        }))
    }

    raw.as_array()
        .and_then(|values| values.iter().take(4).map(one).collect())
        .unwrap_or_default()
}

async fn deadlines(
    db: &mut PgConnection,
    rooms: &[PgRow],
    viewer: Viewer,
    chat_enabled: bool,
) -> Result<HashMap<String, Option<String>>, Error> {
    let mut result = HashMap::new();
    if rooms.is_empty() || viewer.delegated() || !chat_enabled {
        return Ok(result);
    }
    let (rooms, users): (Vec<String>, Vec<String>) = rooms.iter()
        .map(|row| Ok((row.try_get("id")?, row.try_get("user_id")?)))
        .collect::<Result<Vec<_>, Error>>()?.into_iter().unzip();
    let sql = format!(r#"
        SELECT ru.room_id::text, i.kind,
               to_char(max(i.expires_at) AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"Z"') AS expires,
               bool_or(i.expires_at IS NULL) AS indefinite
          FROM unnest($1::text[]::uuid[], $2::text[]::uuid[]) key(room_id, user_id)
          JOIN public.messenger_room_users ru ON ru.room_id=key.room_id AND ru.user_id=key.user_id
          JOIN public.messenger_rooms r ON r.id=ru.room_id
          JOIN public.connections c ON c.id=r.connection_id AND c.active
          JOIN public.messenger_users u ON u.id=ru.user_id AND NOT u.is_ai AND u.service_id=c.service_id
          JOIN public.messenger_interactions i ON i.connection_id=c.id AND i.service_id=c.service_id
               AND i.agent_id=c.agent_id AND i.room_id IN (r.id::text, r.external_id)
               AND (i.user_id IS NULL OR i.user_id=u.external_id)
          JOIN public.messenger_messages m ON m.id::text=i.prompt_message_id
               AND m.messenger_room_id=r.id AND m.connection_id=c.id
         WHERE NOT ru.archived AND i.status='PENDING' AND (i.expires_at IS NULL OR i.expires_at>now())
               AND m.platform='internal' AND m.direction='outbound' AND {VISIBLE}
         GROUP BY ru.room_id, i.kind"#);
    for row in query(&sql).bind(&rooms).bind(&users).fetch_all(db).await? {
        let kind: String = row.try_get("kind")?;
        if !viewer.may_answer(&kind) {
            continue;
        }
        let id: String = row.try_get("room_id")?;
        if row.try_get("indefinite")? {
            result.insert(id, None);
        } else {
            let expires: String = row.try_get("expires")?;
            let latest = result.entry(id).or_insert_with(|| Some(expires.clone()));
            if let Some(old) = latest
                && expires > *old
            {
                *old = expires;
            }
        }
    }
    for value in result.values_mut().flatten() {
        *value = value.replace(".000000Z", "Z");
    }
    Ok(result)
}

async fn choice_projections(
    db: &mut PgConnection,
    ids: &[String],
    viewer: Viewer,
) -> Result<HashMap<String, Value>, Error> {
    let rows = query(r#"
        SELECT m.id::text AS message_id, i.id::text, i.kind, i.reference, i.title, i.body,
               i.metadata, i.user_id, i.options, i.free_text, i.resolution,
               CASE WHEN i.status='PENDING' AND i.expires_at<=now() THEN 'EXPIRED' ELSE i.status END AS status,
               to_char(i.expires_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"Z"') AS expires
          FROM public.messenger_messages m
          JOIN public.connections c ON c.id=m.connection_id
          JOIN public.messenger_interactions i ON i.prompt_message_id=m.id::text
               AND i.connection_id=m.connection_id AND i.service_id=m.service_id
               AND i.room_id=m.messenger_room_id::text AND i.agent_id=c.agent_id
         WHERE m.id=ANY($1::text[]::uuid[]) AND m.platform='internal' AND m.direction='outbound'
         ORDER BY i.created_at, i.id"#,
    ).bind(ids).fetch_all(db).await?;
    let recipient = viewer.recipient();
    rows.iter().map(|row| {
        let kind: String = row.try_get("kind")?;
        let status: String = row.try_get("status")?;
        let target: Option<String> = row.try_get("user_id")?;
        let expires: Option<String> = row.try_get("expires")?;
        let metadata: Value = row.try_get("metadata")?;
        let resolution: Option<Value> = row.try_get("resolution")?;
        let authorized = viewer.may_answer(&kind) && recipient.as_ref().is_some_and(|recipient|
            target.as_ref().is_none_or(|target| target == recipient));
        let options: Value = row.try_get("options")?;
        let options = options.as_array().into_iter().flatten().filter_map(|option|
            Some(json!({"id": option["id"].as_str()?, "label": option["label"].as_str()?})))
            .collect::<Vec<_>>();
        Ok((row.try_get("message_id")?, json!({
            "id": row.try_get::<String, _>("id")?,
            "reference": row.try_get::<String, _>("reference")?,
            "title": row.try_get::<String, _>("title")?,
            "body": row.try_get::<String, _>("body")?,
            "body_html": if authorized { metadata["_body_html"].as_str() } else { None },
            "process_diagram": if authorized {
                crate::standalone_choices::authorization_process_diagram(&kind, &metadata)
            } else { None },
            "options": options,
            "free_text": row.try_get::<bool, _>("free_text")?,
            "status": status,
            "expires_at": expires.map(|value| value.replace(".000000Z", "Z")),
            "selected_option_id": resolution.as_ref().and_then(|value| value["option_id"].as_str()),
            "can_answer": authorized && status=="PENDING" && (kind!="process_human_activity"
                || metadata[crate::standalone_choices::NATIVE_MARKER].as_bool()==Some(true)),
            "is_authorization": matches!(kind.as_str(), "remembered_permission" | "tool_action_authorization" | "mail_approval"),
        })))
    }).collect()
}

pub(crate) async fn project_messages(
    db: &mut PgConnection,
    ids: &[String],
    viewer: Option<Viewer>,
) -> Result<Vec<Message>, Error> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let sql = format!(
        r#"SELECT m.id::text, m.remote_message_id, m.platform, m.direction, m.text, m.metadata,
                  m.status, m.reply_to, m.topic_overridden,
                  (CASE WHEN m.topic_overridden THEN m.topic_id ELSE COALESCE(r.topic_id,m.topic_id) END)::text AS topic_id,
                  r.id::text AS room_id, r.external_id AS room_locator,
                  COALESCE(service.code,m.platform) AS service_code,
                  to_char(m.created_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"Z"') AS created_at,
                  {MEMBER}
             FROM public.messenger_messages m JOIN public.messenger_rooms r ON r.id=m.messenger_room_id
             LEFT JOIN public.services service ON service.id=m.service_id
             LEFT JOIN public.messenger_users u ON u.service_id=m.service_id AND u.external_id=({JOURNAL_SENDER})
             LEFT JOIN public.messenger_room_users ru ON ru.room_id=r.id AND ru.user_id=u.id
             LEFT JOIN public.users account ON account.id=({ACCOUNT})
            WHERE m.id=ANY($1::text[]::uuid[]) AND {VISIBLE}
            ORDER BY m.created_at,{NATIVE_TIME_TIE},m.id"#
    );
    let rows = query(&sql).bind(ids).fetch_all(&mut *db).await?;
    let file_rows = query(
        "SELECT link.message_id::text, f.id::text, f.name, f.mime_type, f.size_bytes, f.kind
           FROM public.messenger_message_files link
           JOIN public.messenger_files f ON f.id=link.file_id AND f.deleted_at IS NULL
          WHERE link.message_id=ANY($1::text[]::uuid[]) ORDER BY link.message_id,link.position"
    ).bind(ids).fetch_all(&mut *db).await?;
    let file_ids = file_rows
        .iter()
        .map(|row| row.try_get::<String, _>("id"))
        .collect::<Result<Vec<_>, _>>()?;
    let names = registered_names(db, &file_ids).await?;
    let mut files_by_message = HashMap::<String, Vec<Attachment>>::new();
    for row in file_rows {
        let id: String = row.try_get("id")?;
        files_by_message.entry(row.try_get("message_id")?).or_default().push(Attachment {
            name: names.get(&id).cloned().unwrap_or(row.try_get("name")?),
            id,
            uri: String::new(),
            mime_type: row.try_get("mime_type")?,
            size_bytes: row.try_get("size_bytes")?,
            kind: row.try_get("kind")?,
        });
    }
    let mut answers = answer_projections(db, ids).await?;
    let mut choices = if let Some(viewer) = viewer {
        choice_projections(db, ids, viewer).await?
    } else {
        HashMap::new()
    };
    rows.iter().map(|row| {
        let id: String = row.try_get("id")?;
        let direction: String = row.try_get("direction")?;
        let platform: String = row.try_get("platform")?;
        let meta: Value = row.try_get("metadata")?;
        let text: String = row.try_get("text")?;
        let room_locator: String = row.try_get("room_locator")?;
        let service: String = row.try_get("service_code")?;
        let created: String = row.try_get("created_at")?;
        let sender = member(row)?;
        let is_mine = sender.as_ref().is_some_and(|sender| match viewer {
            Some(Viewer::Human { id, .. }) => !sender.is_ai && sender.galaris_user_id == Some(id),
            Some(Viewer::Agent(agent)) => sender.is_ai && sender.agent_id == Some(agent),
            None => false,
        });
        let mut files = files_by_message.remove(&id).unwrap_or_default();
        for file in &mut files {
            file.uri = format!("{}://{}/{}", service, locator(&room_locator), file.id);
        }
        let outbound_native = platform=="internal" && direction=="outbound";
        let deep_submission_id = if outbound_native {
            meta["deep_submission"].as_str().and_then(|value| native_resource_id(value).ok())
        } else {
            None
        };
        Ok(Message {
            external_id: row.try_get("remote_message_id")?,
            room_id: row.try_get("room_id")?,
            direction,
            text: visible_text(&text),
            resource_uris: meta["resource_uris"].as_array().into_iter().flatten()
                .filter_map(Value::as_str).map(str::to_owned).collect(),
            deep_submission_id,
            mcp_presentations: if outbound_native {
                presentations(&meta["galaris.mcp-presentations/v1"])
            } else {
                Vec::new()
            },
            topic_id: row.try_get("topic_id")?,
            topic_overridden: row.try_get("topic_overridden")?,
            sender,
            reply_to: row.try_get("reply_to")?,
            files,
            status: row.try_get("status")?,
            created_at: created.replace(".000000Z", "Z"),
            is_mine,
            interaction: choices.remove(&id),
            interaction_answer: answers.remove(&id),
            id,
        })
    }).collect()
}

async fn answer_projections(db: &mut PgConnection, ids: &[String]) -> Result<HashMap<String, Value>, Error> {
    query(
        "SELECT m.id::text, i.title, i.reference, option->>'label' AS answer
           FROM public.messenger_messages m
           JOIN public.connections c ON c.id=m.connection_id
           JOIN public.messenger_interactions i ON i.reference=m.metadata->>'interaction_reference'
                AND i.connection_id=m.connection_id AND i.service_id=m.service_id
                AND i.room_id=m.messenger_room_id::text AND i.agent_id=c.agent_id
           CROSS JOIN LATERAL jsonb_array_elements(i.options) option
          WHERE m.id=ANY($1::text[]::uuid[]) AND m.platform='internal' AND m.direction='inbound'
            AND option->>'id'=m.metadata->>'selected_option_id' AND jsonb_typeof(option->'label')='string'"
    ).bind(ids).try_map(|row| {
        Ok((row.try_get("id")?, json!({
            "title": row.try_get::<String, _>("title")?,
            "reference": row.try_get::<String, _>("reference")?,
            "answer": row.try_get::<String, _>("answer")?,
        })))
    }).fetch_all(db).await.map(|answers| answers.into_iter().collect())
}
