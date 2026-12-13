//! Move a selection as one block in the caller's personal Document library.

use std::collections::{BTreeSet, HashSet};

use axum::routing::post;

use super::order_placements::{
    Branch, Kind, ListPlacement, Node, detach_documents, stale_anchor, store_order,
    validate_ancestry, visible,
};
use super::*;

const MAX_DOCUMENTS: usize = 5_000;

pub(super) fn routes() -> Router<AppState> {
    Router::new().route("/api/documents/order/batch", post(move_batch))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    node: Node,
    document_ids: Vec<Uuid>,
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

impl Request {
    fn branch(&self, headers: &HeaderMap) -> Result<Branch, ApiError> {
        let distinct: HashSet<_> = self.document_ids.iter().copied().collect();
        let has_parent = self.parent_id.is_some() || self.parent_document_id.is_some();
        if self.node.kind != Kind::Document
            || self.document_ids.first() != Some(&self.node.id)
            || self.document_ids.len() > MAX_DOCUMENTS
            || distinct.len() != self.document_ids.len()
            || (self.list_only && (has_parent || self.at_root))
            || (self.at_root && has_parent)
            || self.parent_id.zip(self.parent_document_id).is_some()
            || self
                .parent_document_id
                .is_some_and(|id| distinct.contains(&id))
            || self.anchor.is_some_and(|anchor| match anchor.kind {
                Kind::Document => distinct.contains(&anchor.id),
                Kind::Tag => self.parent_document_id.is_some() || self.list_only,
            })
        {
            return Err(invalid_placement(headers));
        }

        Ok(if let Some(tag) = self.parent_id {
            Branch::Folder(tag)
        } else if let Some(parent) = self.parent_document_id {
            Branch::Document(parent)
        } else {
            Branch::List
        })
    }

    fn readable_ids(&self) -> Vec<Uuid> {
        self.document_ids
            .iter()
            .copied()
            .chain(self.parent_document_id)
            .chain(
                self.anchor
                    .filter(|node| node.kind == Kind::Document)
                    .map(|node| node.id),
            )
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    }
}

async fn move_batch(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    body: Result<Json<Request>, JsonRejection>,
) -> Result<StatusCode, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, ACCESS).await?;
    let Json(request) = body.map_err(|_| invalid_placement(&headers))?;
    let branch = request.branch(&headers)?;
    let mut tx = tree_write(&state, &actor, &headers).await?;
    move_in(&mut tx, &actor, &headers, request, branch).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn move_in(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    headers: &HeaderMap,
    request: Request,
    branch: Branch,
) -> Result<(), ApiError> {
    let user = actor.user.id;
    if let Branch::Folder(tag) = branch {
        require_folder(tx, user, tag, headers).await?;
    }
    let global = authorize::lock_any(tx, user, actor.role_id, &["AGENT_MANAGE_ALL"]).await?;
    let readable = request.readable_ids();
    if visible(tx, user, global, Some(&readable), &[]).await?.len() != readable.len() {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "Document not found"));
    }
    if let Branch::Document(parent) = branch {
        validate_ancestry(tx, user, parent, &request.document_ids, headers).await?;
    }

    let (ordered, starting_position) = order(tx, user, global, headers, &request, branch).await?;
    let previous = if request.list_only {
        None
    } else {
        Some(PlacementSnapshot::load(tx, user).await?)
    };
    let (mut changed_tags, old_parents) = if request.list_only {
        (Vec::new(), Vec::new())
    } else {
        detach_documents(
            tx,
            user,
            &request.document_ids,
            matches!(branch, Branch::List),
        )
        .await?
    };
    let mut changed_documents = request.document_ids.clone();
    changed_documents.extend(old_parents);

    let placement = if request.list_only {
        ListPlacement::OrderOnly
    } else {
        ListPlacement::Move {
            ids: &request.document_ids,
            at_root: request.at_root,
        }
    };
    store_order(tx, user, branch, &ordered, starting_position, placement).await?;
    match branch {
        Branch::Folder(id) => changed_tags.push(id),
        Branch::Document(id) => changed_documents.push(id),
        Branch::List => {}
    }
    let sharing_changed = match previous {
        Some(snapshot) => {
            super::stage_placements(tx, user, &request.document_ids, false).await?;
            snapshot
                .reconcile_tree(tx, user, &request.document_ids, &[], &HashSet::new())
                .await?
        }
        None => false,
    };
    publish_change(
        tx,
        user,
        changed_tags,
        changed_documents,
        false,
        true,
        sharing_changed,
    )
    .await?;
    Ok(())
}

async fn order(
    db: &mut PgConnection,
    user: i32,
    global: bool,
    headers: &HeaderMap,
    request: &Request,
    branch: Branch,
) -> Result<(Vec<Uuid>, i64), ApiError> {
    let mut ordered = Vec::new();
    let mut start = 0_i64;
    let index = if let Some(anchor) = request.anchor {
        ordered = match branch {
            Branch::Folder(tag) => {
                sqlx::query_scalar(
                    "SELECT a.document_id FROM public.document_tag_assignments a
                 JOIN public.documents d ON d.id=a.document_id
                 WHERE a.tag_id=$1 AND d.deleted_at IS NULL AND NOT (a.document_id=ANY($2))
                 ORDER BY a.position,lower(d.title),a.document_id",
                )
                .bind(tag)
                .bind(&request.document_ids)
                .fetch_all(&mut *db)
                .await?
            }
            Branch::Document(parent) => {
                sqlx::query_scalar(
                    "SELECT n.document_id FROM public.document_nesting n
                 JOIN public.documents d ON d.id=n.document_id
                 WHERE n.user_id=$1 AND n.parent_document_id=$2 AND d.deleted_at IS NULL
                   AND NOT (n.document_id=ANY($3))
                 ORDER BY n.position,lower(d.title),n.document_id",
                )
                .bind(user)
                .bind(parent)
                .bind(&request.document_ids)
                .fetch_all(&mut *db)
                .await?
            }
            Branch::List => visible(db, user, global, None, &request.document_ids).await?,
        };
        if let Branch::Folder(folder) = branch {
            start = i64::from(last_child_folder(db, user, folder).await?);
        }
        match anchor.kind {
            Kind::Tag => {
                let folder = require_folder(db, user, anchor.id, headers).await?;
                if folder.parent_id != request.parent_id {
                    return Err(stale_anchor());
                }
                // Files belong below all folders regardless of before/after.
                0
            }
            Kind::Document => {
                let index = ordered
                    .iter()
                    .position(|&id| id == anchor.id)
                    .ok_or_else(stale_anchor)?;
                index + usize::from(request.after)
            }
        }
    } else {
        let previous_max: i32 = match branch {
            Branch::Folder(tag) => sqlx::query_scalar(
                "SELECT greatest(
                  COALESCE((SELECT max(position) FROM public.document_tag_assignments WHERE tag_id=$2),0),
                  COALESCE((SELECT max(position) FROM public.document_tags
                            WHERE user_id=$1 AND parent_id=$2 AND deleted_at IS NULL),0)
                 )",
            ).bind(user).bind(tag).fetch_one(&mut *db).await?,
            Branch::Document(parent) => sqlx::query_scalar(
                "SELECT COALESCE(max(position),0) FROM public.document_nesting
                 WHERE user_id=$1 AND parent_document_id=$2",
            ).bind(user).bind(parent).fetch_one(&mut *db).await?,
            Branch::List => sqlx::query_scalar(
                "SELECT COALESCE(max(position),0) FROM public.document_list_positions WHERE user_id=$1",
            ).bind(user).fetch_one(&mut *db).await?,
        };
        start = i64::from(previous_max);
        0
    };
    ordered.splice(index..index, request.document_ids.iter().copied());
    let span = i64::try_from(ordered.len()).map_err(|_| invalid_placement(headers))?;
    if start + span > i64::from(i32::MAX) {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "Document positions are full",
        ));
    }
    Ok((ordered, start))
}

async fn last_child_folder(
    db: &mut PgConnection,
    user: i32,
    folder: Uuid,
) -> Result<i32, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT COALESCE(max(position),0) FROM public.document_tags
         WHERE user_id=$1 AND parent_id=$2 AND deleted_at IS NULL",
    )
    .bind(user)
    .bind(folder)
    .fetch_one(db)
    .await
}
