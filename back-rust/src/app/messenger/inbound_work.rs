//! Bounded projection of live Work links from the canonical inbound journal.

use sqlx::PgConnection;
use uuid::Uuid;

const MAX_LOCATORS: usize = 500;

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
