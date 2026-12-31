//! Best effort provider counts for the authorized page of Chat rooms.
#[cfg(room_polling)]
use super::{external_ingress::Scope, remote::Account};
use crate::core::http::AppState;
#[cfg(room_polling)]
use crate::bridge::room_polling;
#[cfg(room_polling)]
use futures_util::{StreamExt, stream};
use std::collections::HashMap;
#[cfg(room_polling)]
use std::collections::HashSet;
use uuid::Uuid;

#[cfg(test)]
#[path = "tests/unread/mod.rs"]
pub(super) mod tests;

type RoomKey = (i32, Uuid, String);
type Counts = HashMap<RoomKey, i64>;

#[cfg(not(room_polling))]
pub(crate) async fn counts(_: &AppState, _: Vec<RoomKey>) -> Counts {
    Counts::new()
}

#[cfg(room_polling)]
pub(crate) async fn counts(state: &AppState, rooms: Vec<RoomKey>) -> Counts {
    let mut groups = HashMap::<i32, Vec<RoomKey>>::new();
    for room in rooms {
        groups.entry(room.0).or_default().push(room);
    }
    if groups.is_empty() {
        return Counts::new();
    }
    let ids = groups.keys().copied().collect::<Vec<_>>();
    let Ok(accounts) = super::polling::scopes(&state.pool, Some(&ids)).await else {
        tracing::warn!("Provider unread account discovery unavailable");
        return Counts::new();
    };
    let mut pending = stream::iter(accounts)
        .map(|scope| {
            let rooms = groups.remove(&scope.connection_id).unwrap_or_default();
            (scope, rooms)
        })
        .map(|(scope, rooms)| async move {
            let connection = scope.connection_id;
            let result = refresh(state, scope, rooms).await;
            match result {
                Some(counts) => counts,
                _ => {
                    tracing::warn!(connection, "Provider unread counts unavailable");
                    Counts::new()
                }
            }
        })
        .buffer_unordered(4);
    let mut counts = Counts::new();
    loop {
        tokio::select! {
            _ = state.shutdown.cancelled() => break,
            batch = pending.next() => match batch {
                Some(batch) => counts.extend(batch),
                None => break,
            },
        }
    }
    counts
}

#[cfg(room_polling)]
async fn refresh(state: &AppState, scope: Scope, rooms: Vec<RoomKey>) -> Option<Counts> {
    let account = Account::load(state, scope).await?;
    let requested: HashSet<_> = rooms.iter().map(|room| room.2.as_str()).collect();
    let remote = room_polling::unread_counts(&account, &requested).await?;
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
