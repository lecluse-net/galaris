//! Agent-facing read projections of authenticated personal Chat rooms.
//! A cursor belongs to one exact connection and external room identifier.
use super::{DateTime, Tx, Utc, Uuid, Value, encode_locator};
use crate::app::{harness::contracts::InferenceError, messenger::native_input};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
const INVALID: InferenceError =
    InferenceError::InvalidRequest("Use a personal direct room and a cursor from its history.");
const STORAGE: InferenceError = InferenceError::Storage;
const DENIED: InferenceError = InferenceError::Forbidden;
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct History {
    room_id: String,
    limit: Option<i64>,
    cursor: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct Cursor {
    v: i32,
    s: String,
    t: DateTime<Utc>,
    i: Uuid,
}

fn scope(connection: i32, locator: &str) -> String {
    hex::encode(&Sha256::digest(format!("{connection}\0{locator}").as_bytes())[..12])
}
fn decode(raw: &str, expected: &str) -> Result<Cursor, InferenceError> {
    if raw.len() > 512 {
        return Err(INVALID);
    }
    let bytes = URL_SAFE_NO_PAD
        .decode(raw.trim_end_matches('='))
        .map_err(|_| INVALID)?;
    let cursor: Cursor = serde_json::from_slice(&bytes).map_err(|_| INVALID)?;
    if cursor.v != 1 || cursor.s != expected {
        return Err(INVALID);
    }
    Ok(cursor)
}

pub(crate) async fn call(
    tx: &mut Tx<'_>,
    agent: i32,
    requester: i32,
    connection: i32,
    args: Value,
    history: bool,
    replay: Option<(Uuid, &Value)>,
) -> Result<Value, InferenceError> {
    let request = if history {
        let request: History = serde_json::from_value(args).map_err(|_| INVALID)?;
        if request.room_id.trim().is_empty()
            || request.room_id.len() > 512
            || request.room_id.contains('\0')
        {
            return Err(INVALID);
        }
        Some(request)
    } else if args == json!({}) {
        None
    } else {
        return Err(INVALID);
    };
    let room = request.as_ref().map(|r| r.room_id.trim());
    let rows=sqlx::query_as::<_,(Uuid,String,String)>("SELECT r.id,r.external_id,r.label FROM public.messenger_rooms r
        JOIN public.messenger_room_users m ON m.room_id=r.id AND m.role='owner'
        JOIN public.messenger_users u ON u.id=m.user_id AND u.galaris_user_id=$2 AND u.deleted_at IS NULL
        WHERE r.connection_id=$1 AND r.kind='direct' AND r.conversation_type='text'
         AND r.deleted_at IS NULL AND ($3::text IS NULL OR r.external_id=$3 OR r.id::text=$3)
        ORDER BY r.id LIMIT 501 FOR NO KEY UPDATE OF r")
        .bind(connection).bind(requester).bind(room).fetch_all(&mut **tx).await.map_err(|_|STORAGE)?;
    if rows.len() > 500 {
        return Err(InferenceError::BudgetExhausted);
    }
    if let Some(request) = request {
        let [(id, external, _)] = rows.as_slice() else {
            return Err(DENIED);
        };
        let target = native_input::text_target(tx, *id, requester)
            .await?
            .filter(|t| {
                t.agent_id == agent && t.connection_id == connection
            })
            .ok_or(DENIED)?;
        return page(tx, &target, external, request, replay).await;
    }
    let ids: Vec<_> = rows.iter().map(|(id, _, _)| *id).collect();
    let allowed = native_input::personal_text_rooms(tx, &ids, requester, connection, agent).await?;
    let mut rooms = Vec::new();
    for (id, external, label) in rows {
        if allowed.contains(&id) {
            rooms.push(json!({"id":id,"external_id":external,"label":label,"kind":"direct","conversation_type":"text"}));
        }
    }
    Ok(json!({"channel":"internal","count":rooms.len(),"rooms":rooms}))
}

async fn page(
    tx: &mut Tx<'_>,
    target: &native_input::Target,
    external: &str,
    args: History,
    replay: Option<(Uuid, &Value)>,
) -> Result<Value, InferenceError> {
    let limit = args.limit.unwrap_or(20);
    if !(1..=500).contains(&limit) {
        return Err(INVALID);
    }
    let key = scope(target.connection_id, external);
    // A Work may deliberately send into the same room after reading it.
    // Ignore only its newer, server-journalled sends during receipt replay.
    let (own, known) = match replay {
        Some((work, prior)) => (
            Some(work),
            prior["messages"]
                .as_array()
                .ok_or(DENIED)?
                .iter()
                .map(|message| {
                    serde_json::from_value::<Uuid>(message["id"].clone()).map_err(|_| DENIED)
                })
                .collect::<Result<Vec<_>, _>>()?,
        ),
        None => (None, Vec::new()),
    };
    let cursor = args
        .cursor
        .as_deref()
        .filter(|v| !v.is_empty())
        .map(|value| decode(value, &key))
        .transpose()?;
    let mut rows=sqlx::query_as::<_,(Uuid,DateTime<Utc>,Value)>("SELECT m.id,m.created_at,
        jsonb_build_object('id',m.id,'external_id',m.remote_message_id,'platform',m.platform,'text',m.text,'reply_to',m.reply_to,
        'sender',jsonb_build_object('id',u.id,'display_name',u.display_name,'external_id',u.external_id),
        'time',floor(extract(epoch from m.created_at))::bigint,'attachments',
        COALESCE((SELECT jsonb_agg(jsonb_build_object('id',f.id,'uri',$9::text||f.id::text,
            'external_identifier',f.external_identifier,'name',coalesce(stored.name,f.name),
            'mime',f.mime_type,'size',f.size_bytes,'kind',f.kind) ORDER BY a.position)
            FROM public.messenger_message_files a
            JOIN public.messenger_files f ON f.id=a.file_id AND f.connection_id=m.connection_id AND f.deleted_at IS NULL
            JOIN public.file_agent_access rights ON rights.file_id=f.id AND rights.agent_id=$12 AND rights.in_chat
            LEFT JOIN public.files stored ON stored.id=f.id AND stored.deleted_at IS NULL AND stored.purged_at IS NULL
            WHERE a.message_id=m.id),'[]'::jsonb))
        FROM public.messenger_messages m JOIN public.messenger_users u ON u.id=m.sender_messenger_user_id AND u.deleted_at IS NULL
        WHERE m.messenger_room_id=$1 AND m.connection_id=$2 AND m.service_id=$3 AND m.platform='internal'
         AND m.deleted_at IS NULL
         AND ((m.direction='inbound' AND m.status='admitted' AND u.id=$4)
           OR (m.direction='outbound' AND m.status IN ('accepted','sent') AND u.id=$5))
         AND m.metadata->'conversation_output_pending' IS DISTINCT FROM 'true'::jsonb
         AND NOT EXISTS(SELECT FROM public.deep_submissions d WHERE d.message_id=m.id AND d.state='toggle')
         AND ($6::timestamptz IS NULL OR (m.created_at,m.id)<($6,$7::uuid))
         AND ($10::uuid IS NULL OR m.id=ANY($11::uuid[]) OR m.direction<>'outbound'
            OR (m.metadata->>'work_id') IS DISTINCT FROM $10::uuid::text
            OR m.remote_message_id IS DISTINCT FROM 'standalone-tool:'||(m.metadata->>'native_messenger_tool'))
        ORDER BY m.created_at DESC,m.id DESC LIMIT $8 FOR SHARE OF m")
        .bind(target.room_id).bind(target.connection_id).bind(target.service_id)
        .bind(target.sender_id).bind(target.agent_identity).bind(cursor.as_ref().map(|c|c.t))
        .bind(cursor.map(|c|c.i)).bind(limit+1).bind(format!("chat://{}/",encode_locator(external)))
        .bind(own).bind(known).bind(target.agent_id)
        .fetch_all(&mut **tx).await.map_err(|_|STORAGE)?;
    let more = rows.len() > limit as usize;
    rows.truncate(limit as usize);
    let next = if more {
        let (id, created, _) = rows.last().ok_or(STORAGE)?;
        Some(
            URL_SAFE_NO_PAD.encode(
                serde_json::to_vec(&Cursor {
                    v: 1,
                    s: key,
                    t: *created,
                    i: *id,
                })
                .map_err(|_| STORAGE)?,
            ),
        )
    } else {
        None
    };
    let messages: Vec<_> = rows
        .into_iter()
        .rev()
        .map(|(_, _, message)| message)
        .collect();
    Ok(
        json!({"room_id":(!messages.is_empty()).then_some(target.room_id),
        "external_room_id":(!messages.is_empty()).then_some(external),"messages":messages,
        "page":{"limit":limit,"count":messages.len(),"has_more":more,"next_cursor":next}}),
    )
}
