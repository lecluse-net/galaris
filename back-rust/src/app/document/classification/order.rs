//! Move a document or folder relative to its persisted personal siblings.

use std::collections::HashSet;

use super::order_placements::{
    Branch, Kind, ListPlacement, Node, detach_documents, stale_anchor, store_folders, store_order,
    validate_ancestry, visible,
};
use super::*;

pub(super) fn routes() -> Router<AppState> {
    Router::new().route("/api/documents/order", put(reorder))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Move {
    node: Node,
    parent_id: Option<Uuid>,
    parent_document_id: Option<Uuid>,
    #[serde(default)]
    list_only: bool,
    #[serde(default)]
    at_root: bool,
    anchor: Option<Node>,
    #[serde(default)]
    after: bool,
}

impl Move {
    fn validate(&self, headers: &HeaderMap) -> Result<(), ApiError> {
        let is_document = self.node.kind == Kind::Document;
        if self.anchor == Some(self.node)
            || (self.list_only || self.at_root)
                && (!is_document || self.parent_id.is_some() || self.parent_document_id.is_some())
            || (self.list_only && self.at_root)
            || self.parent_document_id.is_some()
                && (!is_document
                    || self.parent_id.is_some()
                    || self.anchor.is_some_and(|node| node.kind != Kind::Document))
        {
            return Err(invalid_placement(headers));
        }
        Ok(())
    }

    fn documents_to_read(&self) -> Vec<Uuid> {
        let mut documents: Vec<_> = (self.node.kind == Kind::Document)
            .then_some(self.node.id)
            .into_iter()
            .chain(self.parent_document_id)
            .chain(
                self.anchor
                    .filter(|anchor| anchor.kind == Kind::Document)
                    .map(|a| a.id),
            )
            .collect();
        documents.sort_unstable();
        documents.dedup();
        documents
    }
}

async fn reorder(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    body: Result<Json<Move>, JsonRejection>,
) -> Result<StatusCode, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, ACCESS).await?;
    let Json(request) = body.map_err(|_| invalid_placement(&headers))?;
    request.validate(&headers)?;
    let mut tx = tree_write(&state, &actor, &headers).await?;
    reorder_in(&mut tx, &actor, &headers, request).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn reorder_in(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    headers: &HeaderMap,
    request: Move,
) -> Result<(), ApiError> {
    let user = actor.user.id;
    let id = request.node.id;
    let selection = [id];
    let requested = request.documents_to_read();
    let global = !requested.is_empty()
        && authorize::lock_any(tx, user, actor.role_id, &["AGENT_MANAGE_ALL"]).await?;
    let db = &mut **tx;
    let old_folder = if request.node.kind == Kind::Tag {
        let old = require_folder(db, user, id, headers).await?;
        let mut cursor = request.parent_id;
        let mut seen = HashSet::from([id]);
        while let Some(parent) = cursor {
            if !seen.insert(parent) {
                return Err(invalid_placement(headers));
            }
            cursor = require_folder(db, user, parent, headers).await?.parent_id;
        }
        Some(old)
    } else {
        if let Some(parent) = request.parent_id {
            require_folder(db, user, parent, headers).await?;
        }
        None
    };
    if !requested.is_empty()
        && visible(db, user, global, Some(&requested), &[])
            .await?
            .len()
            != requested.len()
    {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "Document not found"));
    }
    let branch = if let Some(parent) = request.parent_document_id {
        validate_ancestry(db, user, parent, &selection, headers).await?;
        Some(Branch::Document(parent))
    } else if let Some(folder) = request.parent_id {
        Some(Branch::Folder(folder))
    } else if old_folder.is_none() {
        Some(Branch::List)
    } else {
        None
    };
    let mut siblings = match branch {
        Some(Branch::Document(parent)) => nested_siblings(db, user, parent, id).await?,
        Some(Branch::List) => visible(db, user, global, None, &selection)
            .await?
            .into_iter()
            .map(|id| Node {
                id,
                kind: Kind::Document,
            })
            .collect(),
        _ => folder_siblings(db, user, request.parent_id, request.node).await?,
    };
    let index = if let Some(anchor) = request.anchor {
        siblings
            .iter()
            .position(|node| *node == anchor)
            .ok_or_else(stale_anchor)?
            + usize::from(request.after)
    } else {
        siblings.len()
    };
    siblings.insert(index, request.node);
    if i32::try_from(siblings.len()).is_err() {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "Document positions are full",
        ));
    }

    let folder_changed = old_folder
        .as_ref()
        .is_some_and(|old| old.parent_id != request.parent_id);
    let moving_document = old_folder.is_none() && !request.list_only;
    let previous = if folder_changed || moving_document {
        Some(PlacementSnapshot::load(db, user).await?)
    } else {
        None
    };
    let (mut changed_tags, mut changed_documents) = if moving_document {
        detach_documents(db, user, &selection, matches!(branch, Some(Branch::List))).await?
    } else {
        (Vec::new(), Vec::new())
    };
    let had_folder = !changed_tags.is_empty();
    if folder_changed {
        sqlx::query(
            "UPDATE public.document_tags SET parent_id=$2,updated_at=now(),updated_by=$3 WHERE id=$1",
        )
        .bind(id).bind(request.parent_id).bind(user).execute(&mut *db).await?;
        changed_tags.extend(old_folder.and_then(|folder| folder.parent_id));
    }
    if !request.list_only {
        changed_tags.extend(request.parent_id);
    }
    if moving_document {
        changed_documents.push(id);
        changed_documents.extend(request.parent_document_id);
    }

    // Applying a stable partition after placing the anchor keeps folders
    // ahead of documents without changing each kind's relative order.
    let (folders, documents): (Vec<_>, Vec<_>) = siblings
        .into_iter()
        .partition(|node| node.kind == Kind::Tag);
    let folders: Vec<_> = folders.into_iter().map(|node| node.id).collect();
    let documents: Vec<_> = documents.into_iter().map(|node| node.id).collect();
    if !folders.is_empty() {
        store_folders(db, &folders).await?;
    }
    if let Some(branch) = branch
        && !documents.is_empty()
    {
        let placement = if request.list_only {
            ListPlacement::OrderOnly
        } else {
            ListPlacement::Move {
                ids: &selection,
                at_root: request.at_root,
            }
        };
        store_order(
            db,
            user,
            branch,
            &documents,
            folders.len() as i64,
            placement,
        )
        .await?;
    }
    let sharing_changed = if let Some(snapshot) = previous {
        let documents = if moving_document {
            selection.as_slice()
        } else {
            &[]
        };
        let folders = if folder_changed {
            selection.as_slice()
        } else {
            &[]
        };
        super::stage_placements(db, user, documents, folder_changed).await?;
        snapshot
            .reconcile_tree(db, user, documents, folders, &HashSet::new())
            .await?
    } else {
        false
    };
    let catalogue = !request.list_only && request.parent_document_id.is_none();
    let list_changed =
        request.list_only || moving_document && (request.parent_id.is_none() || !had_folder);
    publish_change(
        db,
        user,
        changed_tags,
        changed_documents,
        catalogue,
        list_changed,
        sharing_changed,
    )
    .await?;
    Ok(())
}

async fn folder_siblings(
    db: &mut PgConnection,
    user: i32,
    folder: Option<Uuid>,
    moving: Node,
) -> Result<Vec<Node>, sqlx::Error> {
    let siblings: Vec<(Uuid, bool)> = sqlx::query_as(
        "SELECT id,folder FROM (
           SELECT t.id,true AS folder,t.position,lower(t.name) AS title
           FROM public.document_tags t
           WHERE t.user_id=$1 AND t.parent_id IS NOT DISTINCT FROM $2
             AND t.deleted_at IS NULL AND (NOT $3 OR t.id<>$4)
           UNION ALL
           SELECT d.id,false,a.position,lower(d.title)
           FROM public.document_tag_assignments a JOIN public.documents d ON d.id=a.document_id
           WHERE a.tag_id=$2 AND d.deleted_at IS NULL AND ($3 OR d.id<>$4)
         ) AS siblings ORDER BY position,title,id",
    )
    .bind(user)
    .bind(folder)
    .bind(moving.kind == Kind::Tag)
    .bind(moving.id)
    .fetch_all(db)
    .await?;
    Ok(siblings
        .into_iter()
        .map(|(id, folder)| Node {
            id,
            kind: if folder { Kind::Tag } else { Kind::Document },
        })
        .collect())
}

async fn nested_siblings(
    db: &mut PgConnection,
    user: i32,
    parent: Uuid,
    moving: Uuid,
) -> Result<Vec<Node>, sqlx::Error> {
    let ids = sqlx::query_scalar(
        "SELECT n.document_id FROM public.document_nesting n
         JOIN public.documents d ON d.id=n.document_id
         WHERE n.user_id=$1 AND n.parent_document_id=$2 AND n.document_id<>$3
           AND d.deleted_at IS NULL
         ORDER BY n.position,lower(d.title),n.document_id",
    )
    .bind(user)
    .bind(parent)
    .bind(moving)
    .fetch_all(db)
    .await?;
    Ok(ids
        .into_iter()
        .map(|id| Node {
            id,
            kind: Kind::Document,
        })
        .collect())
}
