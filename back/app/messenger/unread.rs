//! Best effort provider counts for the authorized page of Chat rooms.
//! Talk is currently the only bridge with the UNREAD capability.
use super::{external_ingress::{Scope, talk}, remote::Account};
use crate::{bridge::nextcloud, core::http::AppState};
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
    if groups.is_empty() {
        return Counts::new();
    }
    let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
    let ids = groups.keys().copied().collect::<Vec<_>>();
    let Ok(Ok(accounts)) = timeout(Duration::from_secs(2), talk::scopes(&state.pool, Some(&ids))).await else {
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
            let result = timeout(Duration::from_secs(2), refresh(state, scope, rooms)).await;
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
    if tokio::time::timeout_at(deadline, async {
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

async fn refresh(state: &AppState, scope: Scope, rooms: Vec<RoomKey>) -> Option<Counts> {
    let account = Account::load(state, scope).await?;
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
