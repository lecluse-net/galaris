//! Personal Chat inbox counters from the canonical Messenger journal.

use super::{VISIBLE, Viewer, configured_channels};
use galaris_database::{Error, PgConnection, Row, query, query_scalar};
use serde::Serialize;

// Globally configurable Messenger BridgeSpec kinds shipped by modules.py.
// Mail's BridgeSpec has tool availability, not global-channel availability.
// The questions belonging to the built-in Mail service are excluded below.
const GLOBAL_KINDS: &[&str] = &[
    "internal",
    "matrix",
    "nextcloud_talk",
    "one_bot",
    "telegram",
    "whatsapp",
];

#[derive(Serialize)]
pub struct Summary {
    unread_count: i64,
    pending_question_count: i64,
    pending_question_next_expiry: Option<String>,
}

pub async fn read(db: &mut PgConnection, user: i32, codes: &[String]) -> Result<Summary, Error> {
    let viewer = Viewer::Human {
        id: user,
        permission_decide: codes.iter().any(|code| code == "PERMISSION_DECIDE"),
        mail_edit: codes.iter().any(|code| code == "MAIL_EDIT"),
    };
    // Preserve the legacy ORM's soft-deletion filter explicitly. Also wait
    // for Conversation publication, using the native timeline's visibility
    // predicate, so a staged output cannot increment the badge early.
    let unread_count = query_scalar(&format!(
        "SELECT count(DISTINCT m.id)
         FROM public.messenger_users u
         JOIN public.messenger_room_users ru ON ru.user_id=u.id AND NOT ru.archived
         JOIN public.messenger_rooms r ON r.id=ru.room_id AND r.deleted_at IS NULL
         JOIN public.connections c ON c.id=r.connection_id AND c.service_id=u.service_id
         JOIN public.services s ON s.id=c.service_id AND s.code='chat'
         JOIN public.messenger_messages m ON m.messenger_room_id=r.id
         WHERE u.galaris_user_id=$1 AND NOT u.is_ai AND u.deleted_at IS NULL AND r.conversation_type='text'
           AND m.counts_as_unread AND m.journal_position>COALESCE(ru.read_through_position,0)
           AND m.sender_messenger_user_id IS DISTINCT FROM ru.user_id
           AND {VISIBLE}"
    ))
    .bind(user)
    .fetch_one(&mut *db)
    .await?;

    let mut platforms = configured_channels(db).await?;
    platforms.retain(|kind| GLOBAL_KINDS.contains(&kind.as_str()));
    platforms.push("mail".to_owned());
    // A linked person's archived, inactive, expired, addressed-to-someone-else
    // or unpublished prompt does not contribute, including on external bridges.
    // This is a local read of the already-journaled prompt, not provider history.
    let rows = query(&format!(
        "SELECT i.kind, count(DISTINCT i.id) AS total,
                to_char(min(i.expires_at) AT TIME ZONE 'UTC','YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') AS expiry
         FROM public.messenger_users u
         JOIN public.messenger_room_users ru ON ru.user_id=u.id AND NOT ru.archived
         JOIN public.messenger_rooms r ON r.id=ru.room_id AND r.deleted_at IS NULL
         JOIN public.connections c ON c.id=r.connection_id AND c.service_id=u.service_id AND c.active
         JOIN public.services s ON s.id=c.service_id AND s.code<>'mail'
         JOIN public.messenger_interactions i ON i.connection_id=c.id AND i.service_id=c.service_id
              AND i.agent_id=c.agent_id AND i.room_id IN (r.id::text,r.external_id)
              AND (i.user_id IS NULL OR i.user_id=u.external_id)
         JOIN public.messenger_messages m ON m.id::text=i.prompt_message_id
              AND m.messenger_room_id=r.id AND m.connection_id=c.id
         WHERE r.conversation_type='text' AND NOT u.is_ai AND u.deleted_at IS NULL
           AND (u.galaris_user_id=$1 OR (s.code='chat' AND u.external_id='user:' || $1::int::text))
           AND i.status='PENDING' AND (i.expires_at IS NULL OR i.expires_at>now())
           AND m.platform=ANY($2) AND m.direction='outbound' AND {VISIBLE}
         GROUP BY i.kind"
    ))
    .bind(user)
    .bind(&platforms)
    .fetch_all(db)
    .await?;

    let mut pending_question_count = 0;
    let mut next_expiry: Option<String> = None;
    for row in rows {
        let kind: String = row.try_get("kind")?;
        if viewer.may_answer(&kind) {
            pending_question_count += row.try_get::<i64, _>("total")?;
            if let Some(expiry) = row.try_get::<Option<String>, _>("expiry")?
                && next_expiry.as_ref().is_none_or(|current| &expiry < current)
            {
                next_expiry = Some(expiry);
            }
        }
    }
    Ok(Summary {
        unread_count,
        pending_question_count,
        pending_question_next_expiry: next_expiry.map(|value| value.replace(".000000Z", "Z")),
    })
}
