//! Published journal inputs for Chat read-aloud, with no files or remote history.

use super::{JOURNAL_SENDER, Read, VISIBLE, Viewer, text_room_service, visible_text};
use galaris_database::{Error, PgConnection, Row, query, query_scalar};

#[derive(PartialEq, Eq)]
pub struct Source {
    pub agent_id: Option<i32>,
    // Keep the whole source for the caller's post-provider consistency check.
    journal_text: String,
    journal_position: Option<i64>,
    speaker_identity: Option<String>,
}

impl Source {
    pub fn text(&self) -> String {
        visible_text(&self.journal_text)
    }
}

pub async fn authors(
    db: &mut PgConnection,
    viewer: Viewer,
    room: &str,
) -> Result<Read<Vec<i32>>, Error> {
    match text_room_service(db, viewer, room).await?.as_deref() {
        None => return Ok(Read::NotMember),
        Some("chat") => {}
        Some(_) => return Ok(Read::BridgeRequired),
    }
    let sql = format!(
        r#"SELECT DISTINCT u.agent_id FROM public.messenger_messages m
           JOIN public.services s ON s.id=m.service_id AND s.code='chat'
           JOIN public.messenger_users u ON u.service_id=s.id AND u.external_id=({JOURNAL_SENDER})
           JOIN public.messenger_room_users member ON member.room_id=m.messenger_room_id AND member.user_id=u.id
           WHERE m.messenger_room_id=$1::text::uuid AND {VISIBLE}
               AND u.deleted_at IS NULL AND u.is_ai AND u.agent_id IS NOT NULL
               AND (m.sender_messenger_user_id IS NULL OR m.sender_messenger_user_id=u.id)
           ORDER BY u.agent_id"#
    );
    Ok(Read::Found(query_scalar(&sql).bind(room).fetch_all(db).await?))
}

pub async fn source(
    db: &mut PgConnection,
    viewer: Viewer,
    room: &str,
    message: &str,
) -> Result<Read<Option<Source>>, Error> {
    match text_room_service(db, viewer, room).await?.as_deref() {
        None => return Ok(Read::NotMember),
        Some("chat") => {}
        Some(_) => return Ok(Read::BridgeRequired),
    }
    let sql = format!(
        r#"SELECT m.text, m.journal_position, u.id::text AS speaker_identity,
                  CASE WHEN u.is_ai THEN u.agent_id END AS agent_id
           FROM public.messenger_messages m
           JOIN public.services s ON s.id=m.service_id AND s.code='chat'
           LEFT JOIN public.messenger_users u ON u.service_id=s.id AND u.external_id=({JOURNAL_SENDER})
               AND u.deleted_at IS NULL
               AND (m.sender_messenger_user_id IS NULL OR m.sender_messenger_user_id=u.id)
           WHERE m.messenger_room_id=$1::text::uuid AND m.id=$2::text::uuid AND {VISIBLE}"#
    );
    let Some(row) = query(&sql).bind(room).bind(message).fetch_optional(db).await? else {
        return Ok(Read::Found(None));
    };
    Ok(Read::Found(Some(Source {
        journal_text: row.try_get("text")?,
        journal_position: row.try_get("journal_position")?,
        speaker_identity: row.try_get("speaker_identity")?,
        agent_id: row.try_get("agent_id")?,
    })))
}
