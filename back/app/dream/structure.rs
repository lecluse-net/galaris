//! Reconcile the current locked structure, never the caller's stale projection.
mod references;

use crate::{
    app::{
        document::{self, projection::{self, Source}},
        memory,
    },
    core::http::ApiError,
};
use axum::http::StatusCode;
use sha2::{Digest, Sha256};
use sqlx::PgConnection;
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

type Edges = Vec<(Uuid, Uuid, &'static str)>;

async fn folders(
    db: &mut PgConnection,
    user: i32,
    id: Uuid,
    by_tag: bool,
) -> Result<u64, ApiError> {
    let tags = projection::lock_folders(db, user).await?;
    if !tags
        .iter()
        .any(|t| !t.4 && if by_tag { t.0 == id } else { t.3 == Some(id) })
    {
        return Ok(0);
    }
    let mut retired = Vec::new();
    let mut active = Vec::new();
    for (tag, _, title, previous, deleted) in &tags {
        if *deleted {
            retired.extend(*previous);
        } else {
            active.push((*tag, title.as_str()));
        }
    }
    memory::retire_folder_nodes(db, user, &retired).await?;
    let nodes = memory::companions(db, "folder", None, Some(user), &active).await?;
    let mut tree = BTreeMap::new();
    let mut changed = Vec::new();
    for (tag, parent, _, previous, deleted) in tags {
        if !deleted {
            let node = *nodes.get(&tag).ok_or(sqlx::Error::RowNotFound)?;
            if previous != Some(node) {
                changed.push((tag, node));
            }
            tree.insert(tag, (parent, node));
        }
    }
    let mut sources = nodes.values().copied().collect::<Vec<_>>();
    memory::refresh_indexes(db, &sources).await?;
    projection::bind_folders(db, user, &changed).await?;
    sources.extend(retired);
    let links = folder_links(&tree);
    memory::reconcile_structure_links(db, &sources, &links).await?;
    let ids = tree.keys().copied().collect::<Vec<_>>();
    document::reconcile_folder_placements(db, user, &ids).await?;
    Ok(1)
}

// Walk each branch once. Missing ancestors and cycles invalidate the whole
// branch, including descendants that point into a previously visited cycle.
fn folder_links(tree: &BTreeMap<Uuid, (Option<Uuid>, Uuid)>) -> Edges {
    let mut valid = BTreeMap::new();
    let mut edges = Edges::new();
    for (&tag, &(parent, node)) in tree {
        let mut cursor = Some(tag);
        let mut path = BTreeSet::new();
        let connected = loop {
            let Some(current) = cursor else { break true };
            if let Some(&known) = valid.get(&current) {
                break known;
            }
            let Some(&(next, _)) = tree.get(&current) else { break false };
            if !path.insert(current) {
                break false;
            }
            cursor = next;
        };
        valid.extend(path.into_iter().map(|key| (key, connected)));
        if connected && let Some(&(_, ancestor)) = parent.and_then(|key| tree.get(&key)) {
            edges.push((ancestor, node, "parent_of"));
        }
    }
    edges
}

fn conflict() -> ApiError {
    ApiError::new(StatusCode::CONFLICT, "Attachment source changed")
}

async fn attachments(
    db: &mut PgConnection,
    document: Uuid,
    source: &Source,
) -> Result<Edges, ApiError> {
    let mut entries = Vec::new();
    let mut seen = BTreeSet::new();
    for (name, active) in [
        ("document_attachments", true),
        ("retained_document_attachments", false),
    ] {
        if source.metadata[name].is_null() {
            continue;
        }
        let manifest = source.metadata[name].as_array().ok_or_else(conflict)?;
        for raw in manifest {
            let entry: document::AttachmentEntry =
                serde_json::from_value(raw.clone()).map_err(|_| conflict())?;
            if seen.insert(entry.id) {
                entries.push((entry, active));
            }
        }
    }

    // Existing aliases can share an attachment node. Preserve that binding
    // and only create companions for missing or retired nodes.
    let ids = seen.into_iter().collect::<Vec<_>>();
    let mut bound = BTreeMap::new();
    for (id, owner, node, _) in projection::lock_attachments(db, &ids).await? {
        if owner != document {
            return Err(conflict());
        }
        if let Some(node) = node {
            bound.insert(id, node);
        }
    }
    let ids = bound.values().copied().collect::<Vec<_>>();
    let present = memory::lock_attachment_nodes(db, &ids).await?;
    bound.retain(|_, node| present.contains(node));
    let missing = entries
        .iter()
        .filter(|(entry, _)| !bound.contains_key(&entry.id))
        .map(|(entry, _)| (entry.id, entry.name.as_str()))
        .collect::<Vec<_>>();
    let agent = source.owner_agent_id;
    let user = source.owner_user_id;
    bound.extend(memory::companions(db, "attachment", agent, user, &missing).await?);

    let mut bindings = Vec::with_capacity(entries.len());
    let mut fields = Vec::with_capacity(entries.len());
    let mut edges = Edges::new();
    for (entry, active) in &entries {
        let node = *bound.get(&entry.id).ok_or_else(conflict)?;
        bindings.push((entry.id, node, *active));
        fields.push((
            entry.id,
            node,
            entry.name.as_str(),
            entry.media_type.as_str(),
            i64::try_from(entry.size_bytes).map_err(|_| conflict())?,
        ));
        if *active {
            edges.push((document, node, "has_attachment"));
        }
    }
    // Empty manifests must also retire old bindings and refresh primary URLs.
    if !projection::save_attachments(db, document, &bindings).await?
        || !memory::project_attachment_nodes(db, document, agent, user, &fields).await?
    {
        return Err(conflict());
    }
    let nodes = bound.values().copied().collect::<Vec<_>>();
    memory::refresh_indexes(db, &nodes).await?;
    Ok(edges)
}

/// System maintenance resolves only the current source, never replayed content.
pub(super) async fn scheduled(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    kind: &str,
    id: Uuid,
) -> Result<u64, ApiError> {
    crate::core::user::lock_account_sharing(tx).await?;
    if kind == "folder" {
        return match projection::folder_owner(tx, id).await? {
            Some(user) => folders(tx, user, id, true).await,
            None => Ok(0),
        };
    }
    match projection::lock_projected_source(tx, id).await? {
        Some(source) => reconcile_document(tx, id, source).await,
        None => Ok(0),
    }
}

async fn reconcile_document(
    db: &mut PgConnection,
    id: Uuid,
    source: Source,
) -> Result<u64, ApiError> {
    let digest = Sha256::digest(format!("document:{id}"));
    let key = i64::from_be_bytes(digest[..8].try_into().expect("SHA256 prefix"));
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(key)
        .execute(&mut *db)
        .await?;
    let mut desired = attachments(db, id, &source).await?;
    if matches!(source.document_format.as_str(), "text" | "html") {
        let refs = references::collect(source.content.as_deref().ok_or_else(conflict)?)?;
        let resolved = memory::document_reference_targets(db, &refs).await?;
        desired.extend(resolved.into_iter().map(|(target, attached)| {
            let relation = if attached { "uses_attachment" } else { "references" };
            (id, target, relation)
        }));
    }
    let folders = projection::document_folders(db, id).await?;
    desired.extend(folders.into_iter().map(|folder| (id, folder, "in_folder")));
    memory::reconcile_structure_links(db, &[id], &desired).await?;
    Ok(1)
}

pub(super) async fn reconcile(
    db: &mut PgConnection,
    id: Uuid,
    user: i32,
    agent: i32,
    kind: &str,
) -> Result<u64, ApiError> {
    if kind == "folder" {
        folders(db, user, id, false).await
    } else {
        let source = projection::lock_source(db, id, agent, user).await?.ok_or_else(conflict)?;
        reconcile_document(db, id, source).await
    }
}

#[test]
fn folder_links_require_a_complete_acyclic_ancestry() {
    let node = Uuid::from_u128;
    let tree = BTreeMap::from([
        (node(1), (None, node(11))),
        (node(2), (Some(node(1)), node(12))),
        (node(3), (Some(node(4)), node(13))),
        (node(4), (Some(node(3)), node(14))),
        (node(5), (Some(node(3)), node(15))),
        (node(6), (Some(node(9)), node(16))),
        (node(7), (Some(node(6)), node(17))),
        (node(8), (Some(node(2)), node(18))),
    ]);
    assert_eq!(
        folder_links(&tree),
        [(node(11), node(12), "parent_of"), (node(12), node(18), "parent_of")]
    );
}
