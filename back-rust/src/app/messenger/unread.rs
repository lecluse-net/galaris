//! Best effort provider counts for the authorized page of Chat rooms.
//! Talk is currently the only bridge with the UNREAD capability.
use super::{external_ingress::Scope, remote::Account};
use crate::{
    app::connection::messenger_account::matches_protocol, bridge::nextcloud, core::http::AppState,
};
use futures_util::{StreamExt, stream};
use std::{
    collections::{HashMap, HashSet},
    time::Duration,
};
use tokio::time::timeout;
use uuid::Uuid;

#[cfg(test)]
pub(super) mod tests;

type RoomKey = (i32, Uuid, String);
type Counts = HashMap<RoomKey, i64>;

pub(crate) async fn counts(state: &AppState, rooms: Vec<RoomKey>) -> Counts {
    let mut groups = HashMap::<i32, Vec<RoomKey>>::new();
    for room in rooms {
        groups.entry(room.0).or_default().push(room);
    }
    let mut pending = stream::iter(groups)
        .map(|(connection, rooms)| async move {
            let result = timeout(Duration::from_secs(2), refresh(state, connection, rooms)).await;
            match result {
                Ok(Some(counts)) => counts,
                _ => {
                    tracing::warn!(connection, "Provider unread counts unavailable");
                    Counts::new()
                }
            }
        })
        .buffer_unordered(4);
    let mut counts = Counts::new();
    // Preserve completed requests even if the remaining providers stall.
    if timeout(Duration::from_secs(8), async {
        while let Some(batch) = pending.next().await {
            counts.extend(batch);
        }
    })
    .await
    .is_err()
    {
        tracing::warn!("Provider unread refresh exceeded its deadline");
    }
    counts
}

async fn refresh(state: &AppState, connection: i32, rooms: Vec<RoomKey>) -> Option<Counts> {
    let scope: Option<(i32, i32, Option<String>)> = sqlx::query_as(
        "SELECT c.service_id, c.agent_id, s.messenger_config->>'service' FROM public.connections c
         JOIN public.services s ON s.id=c.service_id
         WHERE c.id=$1 AND c.active AND s.code <> 'chat'",
    )
    .bind(connection)
    .fetch_optional(&state.pool)
    .await
    .ok()?;
    let Some((service_id, agent_id, Some(protocol))) = scope else {
        return Some(Counts::new());
    };
    if !matches_protocol(&protocol, "nextcloud_talk") {
        return Some(Counts::new());
    }
    let account = Account::load(
        state,
        Scope {
            connection_id: connection,
            service_id,
            agent_id,
            protocol: "nextcloud_talk",
        },
    )
    .await?;
    let requested: HashSet<_> = rooms.iter().map(|room| room.2.as_str()).collect();
    let remote = nextcloud::unread_counts(&account, &requested).await?;
    let mut db = state.pool.begin().await.ok()?;
    if !account.current(&mut db).await {
        return None;
    }
    db.commit().await.ok()?;
    Some(
        rooms
            .into_iter()
            .filter_map(|room| {
                let count = remote.get(&room.2)?;
                Some((room, *count))
            })
            .collect(),
    )
}
