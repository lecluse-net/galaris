//! Indexed resources only contribute edges with two current, readable sources.
//! Work and standalone stored files have no corresponding graph node.
use crate::{
    app::document,
    core::{
        authorize,
        http::{ApiError, AppState},
        user::Actor,
    },
};
use futures_util::{StreamExt, stream};
use serde::Deserialize;
use sqlx::{Postgres, Transaction};
use std::collections::HashSet;
use uuid::Uuid;

#[derive(Deserialize, PartialEq, Eq, Hash, Clone)]
struct Endpoint {
    id: Uuid,
    content_id: Uuid,
    source_key: Uuid,
    uri: String,
    fingerprint: String,
    node: Uuid,
    binding: Option<String>,
    generation: Option<i32>,
}

#[derive(sqlx::FromRow, PartialEq, Eq, Hash)]
pub(crate) struct Edge {
    id: Uuid,
    #[sqlx(json)]
    source: Endpoint,
    #[sqlx(json)]
    target: Endpoint,
}

impl Edge {
    pub(crate) fn nodes(&self) -> (Uuid, Uuid, Uuid) {
        (self.id, self.source.node, self.target.node)
    }
}

pub(crate) async fn candidates(
    db: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    agent: i32,
    vertices: &[Uuid],
    limit: i32,
) -> Result<Vec<Edge>, ApiError> {
    if vertices.is_empty() || !sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT FROM public.resource_index_links WHERE state='confirmed' AND relation='same_order')"
    ).fetch_one(&mut **db).await? {
        return Ok(vec![]);
    }
    let mail = authorize::lock_any(
        db,
        actor.user.id,
        actor.role_id,
        &["MAIL_ACCESS", "MAIL_EDIT"],
    )
    .await?;
    let sql = concat!(
        include_str!("live_bindings.sql"),
        include_str!("index_graph.sql")
    )
    .replace(
        "/* document rights */",
        &document::agent_graph_references_sql(),
    );
    Ok(sqlx::query_as(&sql)
        .bind(agent)
        .bind(vertices)
        .bind(limit)
        .bind(mail)
        .fetch_all(&mut **db)
        .await?)
}

pub(crate) fn needs_probe(edges: &[Edge]) -> bool {
    edges
        .iter()
        .any(|e| e.source.binding.is_some() || e.target.binding.is_some())
}

pub(crate) async fn retain_current(
    state: &AppState,
    actor: &Actor,
    agent: i32,
    edges: &mut Vec<Edge>,
) {
    let probes: HashSet<_> = edges
        .iter()
        .flat_map(|e| [&e.source, &e.target])
        .filter(|s| s.binding.is_some())
        .cloned()
        .collect();
    let mut pending = stream::iter(probes)
        .map(|s| async move {
            #[cfg(target_os = "linux")]
            let current = super::catalogue_resources::graph_descriptor_matches(
                state,
                actor,
                agent,
                s.node,
                s.source_key,
                &s.uri,
                &s.fingerprint,
            )
            .await;
            #[cfg(not(target_os = "linux"))]
            let current = false;
            (s.id, current)
        })
        .buffer_unordered(4);
    let mut checked = HashSet::new();
    let _ = tokio::time::timeout(std::time::Duration::from_secs(20), async {
        while let Some((id, current)) = pending.next().await {
            if current {
                checked.insert(id);
            }
        }
    })
    .await;
    let valid = |s: &Endpoint| s.binding.is_none() || checked.contains(&s.id);
    edges.retain(|e| valid(&e.source) && valid(&e.target));
}
