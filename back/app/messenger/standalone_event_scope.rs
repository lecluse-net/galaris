//! Native direct text membership for live Chat alerts, not a send capability.

use galaris_database::{Error, PgConnection, Row, query};

pub struct Membership {
    pub agent: i32,
    pub personal: bool,
    pub represented_agent: bool,
}

pub async fn direct_text_membership(
    db: &mut PgConnection,
    user: i32,
    room: &str,
) -> Result<Option<Membership>, Error> {
    query(
        "SELECT a.id AS agent,
           EXISTS (
             SELECT 1 FROM public.messenger_room_users member
             JOIN public.messenger_users u ON u.id=member.user_id AND u.deleted_at IS NULL
             WHERE member.room_id=r.id AND NOT u.is_ai
               AND (u.galaris_user_id=$1 OR u.external_id='user:' || $1::int::text)
           ) AS personal,
           EXISTS (
             SELECT 1 FROM public.messenger_room_users member
             JOIN public.messenger_users u ON u.id=member.user_id AND u.deleted_at IS NULL
             WHERE member.room_id=r.id AND u.is_ai AND u.agent_id=a.id
           ) AS represented_agent
         FROM public.messenger_rooms r
         JOIN public.connections c ON c.id=r.connection_id
         JOIN public.services s ON s.id=c.service_id AND s.code='chat'
         JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL
         WHERE r.id=$2::text::uuid AND r.deleted_at IS NULL AND r.kind='direct'
           AND r.conversation_type='text'",
    )
    .bind(user)
    .bind(room)
    .try_map(|row| {
        Ok(Membership {
            agent: row.try_get("agent")?,
            personal: row.try_get("personal")?,
            represented_agent: row.try_get("represented_agent")?,
        })
    })
    .fetch_optional(db)
    .await
}
