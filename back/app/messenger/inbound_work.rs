//! Bounded projection of live Work links from the canonical inbound journal.

use sqlx::PgConnection;
use uuid::Uuid;

const MAX_LOCATORS: usize = 500;

/// An archived inbound Work still consumes the original dispatch. A missing
/// live link in a human journal is never proof that dispatch can start over.
pub(crate) async fn already_dispatched(
    db: &mut PgConnection,
    platform: &str,
    source: InboundRoom<'_>,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM public.messenger_messages m
         JOIN public.work w ON w.messenger_message_id=m.id
         WHERE m.platform=$1 AND m.direction='inbound' AND m.connection_id=$2
           AND m.room_id=$3 AND w.agent_id=$4)",
    )
    .bind(platform)
    .bind(source.connection_id)
    .bind(source.room)
    .bind(source.agent_id)
    .fetch_one(db)
    .await
}

pub(crate) struct InboundRoom<'a> {
    pub(crate) connection_id: i32,
    pub(crate) room: &'a str,
    pub(crate) agent_id: i32,
}

/// Outputs follow input order. Callers must already have scoped their journal
/// page and checked the viewer's Work privileges. This port cannot create a
/// Work item, admit a Messenger observation or confer authority to read one.
pub(crate) async fn live_work_for_inbound_rooms(
    db: &mut PgConnection,
    platform: &str,
    rooms: &[InboundRoom<'_>],
) -> Result<Vec<Option<Uuid>>, sqlx::Error> {
    if rooms.len() > MAX_LOCATORS {
        return Err(sqlx::Error::Protocol(
            "Read at most 500 inbound Work links".into(),
        ));
    }
    if rooms.is_empty() {
        return Ok(Vec::new());
    }
    let connections = rooms
        .iter()
        .map(|room| room.connection_id)
        .collect::<Vec<_>>();
    let names = rooms.iter().map(|room| room.room).collect::<Vec<_>>();
    let agents = rooms.iter().map(|room| room.agent_id).collect::<Vec<_>>();
    sqlx::query_scalar(
        "SELECT linked.id
         FROM unnest($2::int[], $3::text[], $4::int[]) WITH ORDINALITY
              AS wanted(connection_id, room_name, agent_id, position)
         LEFT JOIN LATERAL (
            SELECT w.id FROM public.messenger_messages m
            JOIN public.work w ON w.messenger_message_id=m.id AND w.deleted_at IS NULL
            JOIN public.agents a ON a.id=w.agent_id AND a.deleted_at IS NULL
            WHERE m.platform=$1 AND m.direction='inbound' AND m.deleted_at IS NULL
              AND m.connection_id=wanted.connection_id AND m.room_id=wanted.room_name
              AND w.agent_id=wanted.agent_id
            ORDER BY m.created_at,m.id LIMIT 1
         ) linked ON TRUE ORDER BY wanted.position",
    )
    .bind(platform)
    .bind(connections)
    .bind(names)
    .bind(agents)
    .fetch_all(db)
    .await
}

/// Resolve both local identities from the admission journal. The raw recipient
/// on an inbound message is the service's external ID, never its local UUID.
#[derive(sqlx::FromRow)]
pub(crate) struct PeerExchange {
    pub sender_agent: i32,
    pub recipient_agent: i32,
    pub recipient: Uuid,
    pub connection: i32,
    pub platform: String,
    pub room: Uuid,
}

pub(crate) async fn peer_exchange(
    db: &mut PgConnection,
    message: Uuid,
) -> Result<Option<PeerExchange>, sqlx::Error> {
    sqlx::query_as(
        "SELECT s.agent_id AS sender_agent, r.agent_id AS recipient_agent, r.id AS recipient,
                m.connection_id AS connection,m.platform,m.messenger_room_id AS room
         FROM public.messenger_messages m
         JOIN public.messenger_users s ON s.id=m.sender_messenger_user_id AND s.service_id=m.service_id
         JOIN public.messenger_users r ON r.external_id=m.metadata->>'recipient_id' AND r.service_id=m.service_id
         JOIN public.connections c ON c.id=m.connection_id AND c.service_id=m.service_id AND c.agent_id=r.agent_id
         WHERE m.id=$1 AND m.direction='inbound' AND m.status='admitted'
           AND m.messenger_room_id IS NOT NULL AND m.deleted_at IS NULL
           AND s.deleted_at IS NULL AND r.deleted_at IS NULL AND s.agent_id<>r.agent_id
         FOR SHARE OF m,s,r,c",
    ).bind(message).fetch_optional(db).await
}

/// Identity comes from the admitted journal and the live room, never from
/// sender flags in a remote payload. This projection grants no delivery rights.
#[derive(sqlx::FromRow)]
pub(crate) struct DispatchAnchor {
    pub peer: Option<i32>,
    pub requester: Option<i32>,
    pub objective: String,
    pub profile: Option<i32>,
    position: i64,
    room: Uuid,
    connection: i32,
    service: i32,
}

pub(crate) async fn dispatch_anchor(
    db: &mut PgConnection,
    room: Uuid,
    recipient: i32,
    message: Uuid,
) -> Result<Option<DispatchAnchor>, sqlx::Error> {
    sqlx::query_as(
        "SELECT s.agent_id AS peer, s.galaris_user_id AS requester,
                COALESCE(m.text,'') AS objective, a.profile_id AS profile,
                m.journal_position AS position, r.id AS room,
                c.id AS connection, c.service_id AS service
         FROM public.messenger_messages m
         JOIN public.messenger_rooms r ON r.id=m.messenger_room_id AND r.connection_id=m.connection_id
         JOIN public.connections c ON c.id=r.connection_id AND c.active AND c.service_id=m.service_id
         JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL
         JOIN public.messenger_users s ON s.id=m.sender_messenger_user_id AND s.service_id=c.service_id
         JOIN public.messenger_room_users member ON member.user_id=s.id AND member.room_id=r.id
         JOIN public.messenger_users target ON target.service_id=c.service_id AND target.agent_id=a.id
           AND target.external_id=m.metadata->>'recipient_id' AND target.is_ai AND target.deleted_at IS NULL
         JOIN public.messenger_room_users dest ON dest.user_id=target.id AND dest.room_id=r.id
         WHERE m.id=$1 AND r.id=$2 AND a.id=$3 AND m.deleted_at IS NULL AND s.deleted_at IS NULL
           AND r.deleted_at IS NULL AND r.conversation_type='text' AND m.direction='inbound' AND m.status='admitted'
           AND ((NOT s.is_ai AND s.agent_id IS NULL AND s.galaris_user_id=m.requester_user_id)
             OR (s.is_ai AND s.agent_id<>a.id AND s.galaris_user_id IS NULL
                 AND EXISTS(SELECT FROM public.agents peer JOIN public.connections pc ON pc.agent_id=peer.id
                            WHERE peer.id=s.agent_id AND peer.deleted_at IS NULL AND pc.service_id=c.service_id AND pc.active)))
         FOR SHARE OF m,r,c,a,s,member,target,dest",
    ).bind(message).bind(room).bind(recipient).fetch_optional(db).await
}

impl DispatchAnchor {
    /// Only persisted senders, newest first. Include human rows so they
    /// terminate the autonomous chain, even when dispatch runs late.
    pub(crate) async fn recent_senders(
        &self,
        db: &mut PgConnection,
        limit: i64,
    ) -> Result<Vec<(Option<i32>, i64)>, sqlx::Error> {
        sqlx::query_as(
            "SELECT s.agent_id, floor(extract(epoch FROM m.created_at))::bigint
               FROM public.messenger_messages m
               JOIN public.messenger_users s ON s.id=m.sender_messenger_user_id AND s.service_id=m.service_id
              WHERE m.messenger_room_id=$1 AND m.connection_id=$2 AND m.service_id=$3
                AND m.deleted_at IS NULL AND m.journal_position <= $4
                AND ((m.direction='inbound' AND m.status='admitted') OR
                     (m.direction='outbound' AND m.status IN ('accepted','sent')))
              ORDER BY m.journal_position DESC LIMIT $5",
        )
        .bind(self.room).bind(self.connection).bind(self.service).bind(self.position).bind(limit)
        .fetch_all(db).await
    }
}
