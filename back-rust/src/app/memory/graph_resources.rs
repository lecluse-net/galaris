//! Revalidate the exact source identities and their access after provider I/O.
//! Memory still admits both endpoints through the page's ordinary graph policy.
use super::{item_router::authorize_agent, privileges::READ};
use crate::{
    app::file_share::index_graph,
    core::{
        http::{ApiError, AppState},
        user::Actor,
    },
};
use axum::http::HeaderMap;
use sqlx::{Postgres, Transaction};
use std::collections::HashSet;
use uuid::Uuid;

type Db = Transaction<'static, Postgres>;

#[allow(clippy::too_many_arguments)]
pub(super) async fn related(
    mut db: Db,
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    agent: i32,
    seen: &[Uuid],
    focus: Option<Uuid>,
    limit: i32,
) -> Result<(Db, Vec<(Uuid, Uuid, Uuid)>), ApiError> {
    let vertices = focus.as_ref().map(std::slice::from_ref).unwrap_or(seen);
    let mut edges = index_graph::candidates(&mut db, actor, agent, vertices, limit).await?;
    if index_graph::needs_probe(&edges) {
        db.commit().await?;
        index_graph::retain_current(state, actor, agent, &mut edges).await;
        db = state.pool.begin().await?;
        actor.lock_identity(&mut db, headers).await?;
        authorize_agent(&mut db, actor, Some(agent), READ, false).await?;
        if !edges.is_empty() {
            sqlx::query("SET LOCAL jit = off").execute(&mut *db).await?;
            let current: HashSet<_> =
                index_graph::candidates(&mut db, actor, agent, vertices, limit)
                    .await?
                    .into_iter()
                    .collect();
            edges.retain(|e| current.contains(e));
        }
    }
    Ok((db, edges.iter().map(index_graph::Edge::nodes).collect()))
}

#[cfg(test)]
mod tests;
