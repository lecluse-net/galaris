//! Local Messenger owner for the ordinary Chat tools. There is no transport
//! fallback and no effect other than canonical directory identity hydration.

use galaris_database::{Error, Postgres, Row, Transaction, query, query_scalar};
use galaris_services::function_policy::{self, Account, State};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::standalone_room_read::CHAT_CONNECTION_CHANNEL;

#[path = "conversation_tool_directory.rs"]
mod directory;
#[path = "conversation_tool_history.rs"]
mod history;
#[cfg(test)]
#[path = "conversation_tool_tests.rs"]
mod tests;

type Tx<'a> = Transaction<'a, Postgres>;

/// A live, authorized Chat turn supplies this scope, never model arguments.
/// The room can be a canonical UUID or the exact provider locator.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Scope {
    pub agent_id: i32,
    pub connection_id: i32,
    pub service_id: i32,
    pub room_id: String,
}

pub enum Read<'a> {
    ListRooms,
    RoomHistory {
        room_id: &'a str,
        limit: i64,
        cursor: Option<&'a str>,
    },
    SearchUsers {
        query: &'a str,
    },
}

impl Read<'_> {
    pub fn name(&self) -> &'static str {
        match self {
            Self::ListRooms => "messenger_list_rooms",
            Self::RoomHistory { .. } => "messenger_room_history",
            Self::SearchUsers { .. } => "messenger_search_users",
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Found(Value),
    NoUsers,
    /// Internal Messenger does not implement ROOMS in the legacy contract.
    RoomsNotSupported,
    /// A remote provider would be needed. No partial result is returned.
    BridgeRequired,
    /// Unknown, unbound, inactive, retired or unauthorized; never emit identity details.
    Denied,
    Busy,
    InvalidLimit,
    InvalidCursor,
    DirectoryTooLarge,
    InconsistentJournal,
}

/// A durable worker may retain this receipt verbatim. It carries the separate
/// identity witnesses needed for replaying a textual directory result.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Receipt {
    outcome: Outcome,
    identities: Vec<directory::Identity>,
}

impl Receipt {
    pub fn outcome(&self) -> &Outcome {
        &self.outcome
    }
}

pub enum Recorded {
    Receipt(Receipt),
    Refused(Outcome),
}

#[derive(Debug, PartialEq, Eq)]
pub enum Replay {
    Ready,
    Changed,
    Busy,
}

/// The caller owns the admitted turn and the transaction's commit. Revalidate
/// the exact active Chat account and committed tool rule before reading any name,
/// body or attachment. Ask and Disabled cannot become Enabled by fallback.
pub async fn execute(tx: &mut Tx<'_>, scope: &Scope, read: Read<'_>) -> Result<Outcome, Error> {
    Ok(observe(tx, scope, read).await?.outcome)
}

pub async fn execute_recorded(
    tx: &mut Tx<'_>,
    scope: &Scope,
    read: Read<'_>,
) -> Result<Recorded, Error> {
    let result = observe(tx, scope, read).await?;
    Ok(match result.outcome {
        Outcome::Found(_)
        | Outcome::NoUsers
        | Outcome::RoomsNotSupported
        | Outcome::InvalidCursor
        | Outcome::InvalidLimit => Recorded::Receipt(result),
        _ => Recorded::Refused(result.outcome),
    })
}

async fn observe(tx: &mut Tx<'_>, scope: &Scope, read: Read<'_>) -> Result<Receipt, Error> {
    let (room, channels) = match admit(tx, scope, read.name()).await? {
        Ok(authority) => authority,
        Err(outcome) => {
            return Ok(Receipt {
                outcome,
                identities: Vec::new(),
            });
        }
    };
    let (outcome, identities) = match read {
        Read::ListRooms => (Outcome::RoomsNotSupported, Vec::new()),
        Read::RoomHistory {
            room_id,
            limit,
            cursor,
        } => (
            history::read(tx, scope, &room, room_id, limit, cursor).await?,
            Vec::new(),
        ),
        Read::SearchUsers { query } => directory::search(tx, scope, query, &channels).await?,
    };
    Ok(Receipt {
        outcome,
        identities,
    })
}

/// A checkpoint is not a new effect. Verify current authority for scopes and
/// objects already disclosed, without searching, refreshing message bodies,
/// or creating/reviving any identity. The caller reuses the saved outcome.
pub async fn reopen(
    tx: &mut Tx<'_>,
    scope: &Scope,
    read: Read<'_>,
    receipt: &Receipt,
) -> Result<Replay, Error> {
    let (room, channels) = match admit(tx, scope, read.name()).await? {
        Ok(authority) => authority,
        Err(Outcome::Busy) => return Ok(Replay::Busy),
        Err(_) => return Ok(Replay::Changed),
    };
    let valid = match (read, &receipt.outcome) {
        (Read::ListRooms, Outcome::RoomsNotSupported) => receipt.identities.is_empty(),
        (Read::RoomHistory { room_id, .. }, outcome)
            if locator_length(room_id)
                && (room.external == room_id || room.canonical.eq_ignore_ascii_case(room_id))
                && receipt.identities.is_empty() =>
        {
            match outcome {
                Outcome::Found(value) => history_visible(tx, scope, &room, value).await?,
                Outcome::InvalidCursor | Outcome::InvalidLimit => true,
                _ => false,
            }
        }
        (Read::SearchUsers { .. }, Outcome::Found(Value::String(_)))
            if !receipt.identities.is_empty() =>
        {
            directory::reopen(tx, scope, &channels, &receipt.identities).await?
        }
        (Read::SearchUsers { .. }, Outcome::NoUsers) if receipt.identities.is_empty() => {
            directory::reopen(tx, scope, &channels, &[]).await?
        }
        _ => false,
    };
    Ok(if valid {
        Replay::Ready
    } else {
        Replay::Changed
    })
}

async fn admit(
    tx: &mut Tx<'_>,
    scope: &Scope,
    name: &str,
) -> Result<Result<(Room, Vec<String>), Outcome>, Error> {
    if scope.agent_id <= 0
        || scope.connection_id <= 0
        || scope.service_id <= 0
        || !locator_length(&scope.room_id)
    {
        return Ok(Err(Outcome::Denied));
    }
    if !query_scalar::<_, bool>("SELECT pg_try_advisory_xact_lock_shared(147, $1)")
        .bind(scope.service_id)
        .fetch_one(&mut **tx)
        .await?
    {
        return Ok(Err(Outcome::Busy));
    }
    let account = Account {
        connection: scope.connection_id,
        service: scope.service_id,
        agent: scope.agent_id,
    };
    let sql = format!(
        "SELECT s.code, s.messenger_config->>'service' AS messenger_kind,
                   lower({CHAT_CONNECTION_CHANNEL}) IN ('true','1') AS channel
         FROM public.connections c JOIN public.services s ON s.id=c.service_id
         JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL
         WHERE c.id=$1 AND c.agent_id=$2 AND c.service_id=$3 AND c.active
         FOR SHARE OF c,s,a",
    );
    let Some(row) = query(&sql)
        .bind(account.connection)
        .bind(account.agent)
        .bind(account.service)
        .fetch_optional(&mut **tx)
        .await?
    else {
        return Ok(Err(Outcome::Denied));
    };
    let service: &str = row.try_get("code")?;
    let kind: Option<&str> = row.try_get("messenger_kind")?;
    if service != "chat" || kind != Some("internal") {
        return Ok(Err(if kind.is_some() && kind != Some("internal") {
            Outcome::BridgeRequired
        } else {
            Outcome::Denied
        }));
    }
    let channels = configured_channels(tx).await?;
    if !row.try_get::<bool, _>("channel")? || !channels.iter().any(|kind| kind == "internal") {
        return Ok(Err(Outcome::Denied));
    }
    if !function_policy::committed(tx, account, name, "tool", State::Enabled)
        .await?
        .is_some_and(|decision| decision.state == State::Enabled)
    {
        return Ok(Err(Outcome::Denied));
    }
    let Some(room) = current_room(tx, scope).await? else {
        return Ok(Err(Outcome::Denied));
    };
    Ok(Ok((room, channels)))
}

async fn history_visible(
    tx: &mut Tx<'_>,
    scope: &Scope,
    room: &Room,
    result: &Value,
) -> Result<bool, Error> {
    let Some(messages) = result["messages"]
        .as_array()
        .filter(|items| items.len() <= 500)
    else {
        return Ok(false);
    };
    if messages.is_empty() {
        return Ok(result["room_id"].is_null() && result["external_room_id"].is_null());
    }
    if result["room_id"] != room.canonical || result["external_room_id"] != room.external {
        return Ok(false);
    }
    let mut seen = Vec::with_capacity(messages.len());
    for msg in messages {
        let Some(id) = msg["id"].as_str() else {
            return Ok(false);
        };
        let sender = &msg["sender"];
        let (sender, in_scope) = match (sender["id"].as_str(), sender["external_id"].as_str()) {
            (Some(id), Some(external)) => (Some(id), Some(external)),
            (None, None) if sender["id"].is_null() && sender["external_id"].is_null() => {
                (None, None)
            }
            _ => return Ok(false),
        };
        let Some(attachments) = msg["attachments"]
            .as_array()
            .filter(|items| items.len() <= 20)
        else {
            return Ok(false);
        };
        let Some(files) = attachments
            .iter()
            .map(|file| file["id"].as_str())
            .collect::<Option<Vec<_>>>()
        else {
            return Ok(false);
        };
        seen.push(json!({"id":id,"sender":sender,"external":in_scope,"files":files}));
    }
    let count:i64=query_scalar(r#"
        WITH matched AS (
            SELECT m.id
            FROM jsonb_to_recordset($1::jsonb) AS seen(id text,sender text,external text,files text[])
            JOIN public.messenger_messages m ON m.id=CASE WHEN pg_input_is_valid(seen.id,'uuid') THEN seen.id::uuid END
                     AND m.connection_id=$2 AND m.service_id=$3 AND m.messenger_room_id=$4::text::uuid AND m.room_id=$5
                     AND m.platform='internal' AND m.deleted_at IS NULL
                     AND m.metadata->'conversation_output_pending' IS DISTINCT FROM 'true'::jsonb
            LEFT JOIN public.messenger_users identity ON identity.service_id=m.service_id AND identity.deleted_at IS NULL AND identity.external_id=(
                CASE WHEN m.direction='inbound' THEN nullif(m.user_id,'') ELSE nullif(m.metadata->>'sender_id','') END)
            WHERE identity.id::text IS NOT DISTINCT FROM seen.sender AND identity.external_id IS NOT DISTINCT FROM seen.external
              AND NOT EXISTS (SELECT 1 FROM unnest(seen.files) AS wanted(file_id) WHERE NOT EXISTS (
                    SELECT 1 FROM public.messenger_message_files link JOIN public.messenger_files f ON f.id=link.file_id
                    WHERE link.message_id=m.id AND f.id::text=wanted.file_id AND f.connection_id=m.connection_id AND f.deleted_at IS NULL
                    FOR SHARE OF link,f
              ))
            FOR SHARE OF m
        ) SELECT count(DISTINCT id) FROM matched
    "#).bind(Value::Array(seen)).bind(scope.connection_id).bind(scope.service_id).bind(&room.canonical).bind(&room.external)
        .fetch_one(&mut **tx).await?;
    Ok(count == messages.len() as i64)
}

async fn configured_channels(tx: &mut Tx<'_>) -> Result<Vec<String>, Error> {
    let value: Option<Option<String>> = query_scalar(
        "SELECT value FROM public.params WHERE name='MESSENGER_ENABLED_CHANNELS' FOR SHARE",
    )
    .fetch_optional(&mut **tx)
    .await?;
    Ok(match value.flatten() {
        None => vec!["internal".to_owned()],
        Some(value) => serde_json::from_str::<Vec<Value>>(&value)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|kind| kind.as_str().map(str::to_owned))
            .collect(),
    })
}

struct Room {
    canonical: String,
    external: String,
    cursor_scope: String,
}

async fn current_room(tx: &mut Tx<'_>, scope: &Scope) -> Result<Option<Room>, Error> {
    let rows = query(
        "SELECT r.id::text AS canonical,r.external_id,
                left(encode(sha256(convert_to(r.connection_id::text,'UTF8') || decode('00','hex')
                    || convert_to(r.external_id,'UTF8')),'hex'),24) AS cursor_scope
         FROM public.messenger_rooms r
         JOIN public.messenger_room_users member ON member.room_id=r.id
         JOIN public.messenger_users identity ON identity.id=member.user_id
         WHERE r.connection_id=$1 AND r.deleted_at IS NULL AND r.conversation_type='text'
           AND (r.id::text=$2 OR r.external_id=$2)
           AND identity.service_id=$3 AND identity.agent_id=$4
           AND identity.is_ai AND identity.deleted_at IS NULL
           AND identity.external_id='agent:' || $4::integer::text
         LIMIT 2 FOR SHARE OF r,member,identity",
    )
    .bind(scope.connection_id)
    .bind(&scope.room_id)
    .bind(scope.service_id)
    .bind(scope.agent_id)
    .fetch_all(&mut **tx)
    .await?;
    let [row] = rows.as_slice() else {
        return Ok(None);
    };
    Ok(Some(Room {
        canonical: row.try_get("canonical")?,
        external: row.try_get("external_id")?,
        cursor_scope: row.try_get("cursor_scope")?,
    }))
}

fn locator_length(s: &str) -> bool {
    !s.is_empty() && s.len() <= 2_048 && s.chars().count() <= 512 && !s.contains('\0')
}
