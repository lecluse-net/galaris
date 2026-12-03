//! Explicit references of a published native Messenger message.

use std::collections::HashSet;

use galaris_database::{Error, PgConnection, Row, query};
use serde_json::Value;

use super::{ROOM_ROWS, Read, VISIBLE, Viewer};

pub struct References {
    pub agent_id: i32,
    pub position: Option<i64>,
    pub uris: Vec<String>,
}

pub async fn references(
    db: &mut PgConnection, viewer: Viewer, room: &str, message: &str,
) -> Result<Read<Option<References>>, Error> {
    let sql = format!(
        r"WITH room AS ({ROOM_ROWS} AND r.conversation_type='text' AND r.id=$3::text::uuid)
        SELECT room.service_code,room.agent_id,m.id IS NOT NULL AS published,m.journal_position,
               m.metadata->'resource_uris' AS resources
          FROM room LEFT JOIN public.messenger_messages m
            ON m.messenger_room_id=room.id AND m.connection_id=room.connection_id
           AND m.id=$4::text::uuid AND m.platform='internal'
           AND m.service_id=(SELECT id FROM public.services WHERE code='chat')
           AND m.status IN ('admitted','accepted','sent') AND {VISIBLE}
         LIMIT 1",
    );
    let row = query(&sql).bind(viewer.identity()).bind(viewer.delegated()).bind(room).bind(message)
        .fetch_optional(db).await?;
    let Some(row) = row else { return Ok(Read::NotMember); };
    if row.try_get::<&str, _>("service_code")? != "chat" { return Ok(Read::BridgeRequired); }
    if !row.try_get::<bool, _>("published")? { return Ok(Read::Found(None)); }
    let resources: Option<Value> = row.try_get("resources")?;
    let mut seen = HashSet::new();
    let uris = resources.as_ref().and_then(Value::as_array).into_iter().flatten().take(20)
        .filter_map(Value::as_str).filter(|uri| uri.len() <= 2048 && seen.insert(*uri))
        .map(str::to_owned).collect();
    Ok(Read::Found(Some(References { agent_id:row.try_get("agent_id")?, position:row.try_get("journal_position")?, uris })))
}
