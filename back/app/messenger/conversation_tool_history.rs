//! Journal projection for the MCP history contract, not the browser Message DTO.

use std::{collections::BTreeMap, fmt::Write as _, sync::LazyLock};

use galaris_database::{Error, Row, query, query_scalar};
use galaris_storage::managed_read::registered_names;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{Outcome, Room, Scope, Tx, locator_length};

#[derive(Deserialize, Serialize)]
struct Cursor {
    v: u32,
    s: String,
    t: String,
    i: String,
}

const MAX_LIMIT: i64 = 500;
const MAX_FILES: usize = 20;

pub(super) async fn read(
    tx: &mut Tx<'_>,
    scope: &Scope,
    room: &Room,
    requested: &str,
    limit: i64,
    cursor: Option<&str>,
) -> Result<Outcome, Error> {
    if !locator_length(requested)
        || (room.external != requested && !room.canonical.eq_ignore_ascii_case(requested))
    {
        return Ok(Outcome::Denied);
    }
    if !(1..=MAX_LIMIT).contains(&limit) {
        return Ok(Outcome::InvalidLimit);
    }
    let cursor = if let Some(raw) = cursor.filter(|raw| !raw.is_empty()) {
        let Some(decoded) = decode(tx, raw, &room.cursor_scope).await? else {
            return Ok(Outcome::InvalidCursor);
        };
        Some(decoded)
    } else {
        None
    };
    let rows = query(HISTORY)
        .bind(scope.connection_id)
        .bind(scope.service_id)
        .bind(&room.canonical)
        .bind(&room.external)
        .bind(cursor.as_ref().map(|cursor| cursor.t.as_str()))
        .bind(cursor.as_ref().map(|cursor| cursor.i.as_str()))
        .bind(limit + 1)
        .fetch_all(&mut **tx)
        .await?;
    let more = rows.len() > limit as usize;
    let page = &rows[..rows.len().min(limit as usize)];
    let ids = page
        .iter()
        .map(|row| row.try_get::<String, _>("id"))
        .collect::<Result<Vec<_>, Error>>()?;
    if ids.is_empty() {
        return Ok(Outcome::Found(
            json!({"room_id":null,"external_room_id":null,"messages":[],
            "page":{"limit":limit,"count":0,"has_more":false,"next_cursor":null}}),
        ));
    }
    let files = query(
        "SELECT f.id::text, link.message_id::text, f.external_identifier, f.name, f.mime_type, f.size_bytes, f.kind
         FROM public.messenger_message_files link
         JOIN public.messenger_files f ON f.id=link.file_id AND f.deleted_at IS NULL AND f.connection_id=$2
         WHERE link.message_id=ANY($1::text[]::uuid[]) ORDER BY link.message_id,link.position",
    ).bind(&ids).bind(scope.connection_id).fetch_all(&mut **tx).await?;
    let names = registered_names(
        &mut **tx,
        &files
            .iter()
            .map(|row| row.try_get::<String, _>("id"))
            .collect::<Result<Vec<_>, Error>>()?,
    )
    .await?;
    let mut attachments = BTreeMap::<String, Vec<Value>>::new();
    let uri_base = format!("chat://{}/", encode_locator(&room.external));
    for row in files {
        let id: String = row.try_get("id")?;
        let entries = attachments.entry(row.try_get("message_id")?).or_default();
        if entries.len() == MAX_FILES {
            return Ok(Outcome::InconsistentJournal);
        }
        entries.push(json!({"id":id,"uri":format!("{uri_base}{id}"),
            "external_identifier":row.try_get::<Option<&str>,_>("external_identifier")?,
            "name":names.get(&id).map(String::as_str).unwrap_or(row.try_get::<&str,_>("name")?),
            "mime":row.try_get::<&str,_>("mime_type")?,"size":row.try_get::<Option<i64>,_>("size_bytes")?,
            "kind":row.try_get::<&str,_>("kind")?}));
    }
    let mut messages = Vec::with_capacity(page.len());
    // Descending keys select the page; the old MCP page bodies are chronological.
    for row in page.iter().rev() {
        let id: &str = row.try_get("id")?;
        let sender: Option<&str> = row.try_get("sender")?;
        if sender.is_some() != row.try_get::<bool, _>("has_sender")? {
            return Ok(Outcome::InconsistentJournal);
        }
        messages.push(json!({"id":id,"external_id":row.try_get::<&str,_>("remote_message_id")?,
            "platform":row.try_get::<&str,_>("platform")?,
            "sender":{"id":sender,"external_id":row.try_get::<Option<&str>,_>("sender_external")?,
                      "display_name":row.try_get::<Option<&str>,_>("sender_name")?.unwrap_or("")},
            "text":row.try_get::<&str,_>("text")?,"attachments":attachments.remove(id).unwrap_or_default(),
            "reply_to":row.try_get::<Option<&str>,_>("reply_to")?,"time":row.try_get::<i64,_>("epoch")?}));
    }
    let next = if more {
        let oldest = page
            .last()
            .ok_or_else(|| Error::Protocol("empty Messenger cursor page".into()))?;
        Some(
            encode(
                tx,
                &Cursor {
                    v: 1,
                    s: room.cursor_scope.clone(),
                    t: oldest.try_get("created")?,
                    i: oldest.try_get("id")?,
                },
            )
            .await?,
        )
    } else {
        None
    };
    Ok(Outcome::Found(
        json!({"room_id":room.canonical,"external_room_id":room.external,"messages":messages,
        "page":{"limit":limit,"count":page.len(),"has_more":more,"next_cursor":next}}),
    ))
}

// Reuse PostgreSQL's native base64/SHA primitives without changing shared
// Cargo dependencies. Check the alphabet and length before SQL decoding, and
// parse untrusted UTF-8/JSON in Rust so malformed cursors do not poison a tx.
async fn decode(tx: &mut Tx<'_>, raw: &str, scope: &str) -> Result<Option<Cursor>, Error> {
    if raw.len() > 512 {
        return Ok(None);
    }
    let value = raw.trim_end_matches('=');
    if value.is_empty()
        || raw.len() - value.len() > 2
        || value.len() % 4 == 1
        || !value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Ok(None);
    }
    let bytes: Vec<u8> = query_scalar(
        "SELECT decode(translate($1::text,'-_','+/') || repeat('=',(4-length($1::text)%4)%4),'base64')",
    ).bind(value).fetch_one(&mut **tx).await?;
    let Ok(cursor) = serde_json::from_slice::<Cursor>(&bytes) else {
        return Ok(None);
    };
    static TIMESTAMP: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
        r"^[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}(?:\.[0-9]{1,6})?(?:Z|[+-][0-9]{2}:[0-9]{2})$",
    ).expect("legacy Messenger cursor timestamp")
    });
    if cursor.v != 1 || cursor.s != scope || !TIMESTAMP.is_match(&cursor.t) {
        return Ok(None);
    }
    let valid: bool =
        query_scalar("SELECT pg_input_is_valid($1,'timestamptz') AND pg_input_is_valid($2,'uuid')")
            .bind(&cursor.t)
            .bind(&cursor.i)
            .fetch_one(&mut **tx)
            .await?;
    Ok(valid.then_some(cursor))
}

async fn encode(tx: &mut Tx<'_>, cursor: &Cursor) -> Result<String, Error> {
    let payload =
        serde_json::to_string(cursor).map_err(|error| Error::Protocol(error.to_string()))?;
    query_scalar("SELECT translate(encode(convert_to($1,'UTF8'),'base64'),E'+/=\\n','-_')")
        .bind(payload)
        .fetch_one(&mut **tx)
        .await
}

fn encode_locator(value: &str) -> String {
    let mut result = String::new();
    for byte in value.trim().bytes() {
        if byte.is_ascii_alphanumeric() || b"!$&'()*+,-.;=@_~:".contains(&byte) {
            result.push(char::from(byte));
        } else {
            let _ = write!(result, "%{byte:02X}");
        }
    }
    result
}

const HISTORY: &str = r#"
WITH page AS (
 SELECT m.id,m.remote_message_id,m.direction,m.user_id,m.platform,m.reply_to,m.text,m.created_at,
        CASE WHEN m.direction='inbound' THEN nullif(m.user_id,'') ELSE nullif(m.metadata->>'sender_id','') END AS author
 FROM public.messenger_messages m
 WHERE m.connection_id=$1 AND m.service_id=$2 AND m.messenger_room_id=$3::text::uuid AND m.room_id=$4
   AND m.platform='internal' AND m.deleted_at IS NULL
   AND m.metadata->'conversation_output_pending' IS DISTINCT FROM 'true'::jsonb
   AND ($5::text IS NULL OR (m.created_at,m.id)<($5::text::timestamptz,$6::text::uuid))
 ORDER BY m.created_at DESC,m.id DESC LIMIT $7
)
SELECT p.id::text,p.remote_message_id,p.platform,p.reply_to,p.text,p.author IS NOT NULL AS has_sender,
       sender.id::text AS sender,sender.external_id AS sender_external,sender.display_name AS sender_name,
       trunc(extract(epoch FROM p.created_at))::bigint AS epoch,
       to_char(p.created_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"+00:00"') AS created
FROM page p LEFT JOIN public.messenger_users sender ON sender.service_id=$2 AND sender.external_id=p.author
ORDER BY p.created_at DESC,p.id DESC
"#;
