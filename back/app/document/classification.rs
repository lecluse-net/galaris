//! Personal Document placement without editing the shared source.

use axum::{
    Json, Router,
    extract::{Path, State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode},
    routing::{get, put},
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{PgConnection, Postgres, Transaction};
use uuid::Uuid;

use crate::core::events::Fact;
use crate::core::{
    authorize,
    http::{ApiError, AppState, localized},
    user::{Actor, lock_account_sharing},
    websocket,
};

use super::{live_acl::{READ as ACCESS, Reader}, manager_projection::PlacementSnapshot};

mod batch_order;
mod folder_sharing;
mod folders;
mod icons;
mod nesting;
mod order;
mod order_placements;
mod sort_order;

pub(super) fn coexist_routes() -> Router<AppState> {
    icons::routes().route("/api/documents/tags", get(catalogue))
        .merge(batch_order::routes())
        .merge(order::routes())
        .merge(sort_order::routes())
        .merge(folders::routes())
        .merge(nesting::routes())
        .route("/api/documents/{document_id}/tags", put(move_document))
}

pub(super) fn routes() -> Router<AppState> {
    folder_sharing::routes()
}

async fn stage_placements(
    db: &mut PgConnection, user: i32, documents: &[Uuid], tree_changed: bool,
) -> Result<(), sqlx::Error> {
    let folders = if tree_changed {
        sqlx::query_scalar("SELECT id FROM public.document_tags WHERE user_id=$1 AND deleted_at IS NULL")
            .bind(user).fetch_all(&mut *db).await?
    } else {
        Vec::new()
    };
    crate::app::memory::stage_document_structure(db, documents, &folders).await
}

#[derive(Serialize, sqlx::FromRow)]
struct Tag {
    id: Uuid,
    name: String,
    parent_id: Option<Uuid>,
    position: i32,
    icon: Option<String>,
    memory_item_id: Option<Uuid>,
}

#[derive(Serialize)]
struct Catalogue {
    user_id: i32,
    tags: Vec<Tag>,
}

async fn catalogue(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<Catalogue>, ApiError> {
    let mut tx = state.pool.begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ").await?;
    if !authorize::check_any_in(&mut *tx, &actor, ACCESS).await? {
        return Err(denied(&headers));
    }
    let tags = sqlx::query_as(
        "SELECT id,name,parent_id,position,icon,memory_item_id FROM public.document_tags
         WHERE user_id=$1 AND deleted_at IS NULL ORDER BY position,lower(name),id",
    )
    .bind(actor.user.id)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(Catalogue {
        user_id: actor.user.id,
        tags,
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Placement {
    #[serde(deserialize_with = "Deserialize::deserialize")]
    tag_id: Option<Uuid>,
    #[serde(default)]
    at_root: bool,
}

pub(super) fn denied(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::FORBIDDEN,
        localized(
            headers,
            [
                "Document access denied.",
                "Accès au document refusé.",
                "无权访问文档。",
            ],
        ),
    )
}

async fn move_document(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    body: Result<Json<Placement>, JsonRejection>,
) -> Result<StatusCode, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, ACCESS).await?;
    let invalid = || invalid_placement(&headers);
    let Json(placement) = body.map_err(|_| invalid())?;
    if placement.at_root && placement.tag_id.is_some() {
        return Err(invalid());
    }
    let user = actor.user.id;
    let (mut tx, global) = tree_write(&state, &actor, &headers).await?;
    require_documents(&mut tx, user, global, &[id], &headers).await?;
    if let Some(tag) = placement.tag_id {
        folder_parent(&mut tx, user, tag, &headers).await?;
    }
    let facts = replace_placement(&mut tx, user, id, placement, None).await?;
    crate::core::events::commit(tx, facts).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn tree_write(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
) -> Result<(Transaction<'static, Postgres>, bool), ApiError> {
    let user = actor.user.id;
    let mut tx = state.pool.begin().await?;
    lock_account_sharing(&mut tx).await?;
    if actor.web_session {
        actor.lock_web_session(&mut tx, headers).await?;
    }
    let reader = Reader::lock(&mut tx, actor).await?.ok_or_else(|| denied(headers))?;
    sqlx::query("SELECT pg_advisory_xact_lock(1195656263,$1)")
        .bind(user)
        .execute(&mut *tx)
        .await?;
    Ok((tx, reader.global))
}

async fn require_documents(
    db: &mut PgConnection,
    user: i32,
    global: bool,
    ids: &[Uuid],
    headers: &HeaderMap,
) -> Result<(), ApiError> {
    let readable = order_placements::visible(db, user, global, Some(ids), &[]).await?;
    if readable.len() != ids.len() {
        return Err(denied(headers));
    }
    Ok(())
}

async fn folder_parent(
    db: &mut PgConnection,
    user: i32,
    tag: Uuid,
    headers: &HeaderMap,
) -> Result<Option<Uuid>, ApiError> {
    sqlx::query_scalar(
        "SELECT parent_id FROM public.document_tags
         WHERE id=$1 AND user_id=$2 AND deleted_at IS NULL",
    )
    .bind(tag)
    .bind(user)
    .fetch_optional(db)
    .await?
    .ok_or_else(|| missing_folder(headers))
}

fn missing_folder(headers: &HeaderMap) -> ApiError {
    ApiError::new(
            StatusCode::NOT_FOUND,
            localized(
                headers,
                [
                    "Folder not found.",
                    "Dossier introuvable.",
                    "未找到文件夹。",
                ],
            ),
    )
}

fn invalid_placement(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        localized(
            headers,
            [
                "Invalid document placement.",
                "Classement du document invalide.",
                "文档分类无效。",
            ],
        ),
    )
}

async fn next_position(
    db: &mut PgConnection,
    user: i32,
    parent: Option<Uuid>,
) -> Result<i32, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT greatest(
           COALESCE((SELECT max(position) FROM public.document_tags
                     WHERE parent_id IS NOT DISTINCT FROM $1 AND user_id=$2 AND deleted_at IS NULL),0),
           COALESCE((SELECT max(position) FROM public.document_tag_assignments WHERE tag_id=$1),0)
         )+1",
    ).bind(parent).bind(user).fetch_one(db).await
}

async fn clear_parent(
    db: &mut PgConnection,
    user: i32,
    id: Uuid,
) -> Result<Option<Uuid>, sqlx::Error> {
    sqlx::query_scalar(
        "DELETE FROM public.document_nesting WHERE user_id=$1 AND document_id=$2
         RETURNING parent_document_id",
    )
    .bind(user)
    .bind(id)
    .fetch_optional(db)
    .await
}

async fn assign_folder(
    db: &mut PgConnection,
    user: i32,
    id: Uuid,
    tag: Uuid,
) -> Result<bool, sqlx::Error> {
    let inserted = sqlx::query(
        "INSERT INTO public.document_tag_assignments(id,tag_id,document_id,position)
         SELECT gen_random_uuid(),$1,$2,greatest(
           COALESCE((SELECT max(position) FROM public.document_tags
                     WHERE parent_id=$1 AND user_id=$3 AND deleted_at IS NULL),0),
           COALESCE((SELECT max(position) FROM public.document_tag_assignments WHERE tag_id=$1),0)
         )+1 ON CONFLICT(tag_id,document_id) DO NOTHING",
    )
    .bind(tag)
    .bind(id)
    .bind(user)
    .execute(db)
    .await?;
    Ok(inserted.rows_affected() > 0)
}

async fn replace_placement(
    db: &mut PgConnection,
    user: i32,
    id: Uuid,
    placement: Placement,
    parent: Option<Uuid>,
) -> Result<Vec<Fact>, sqlx::Error> {
    let previous = PlacementSnapshot::load(db, user).await?;
    let (mut changed_tags, mut parents, had_root) =
        order_placements::detach_documents(db, user, &[id], placement.at_root).await?;
    let previous_parent = parents.pop();
    let previously_classified = !changed_tags.is_empty() || had_root;

    let mut facts = Vec::new();
    if previous_parent != parent {
        facts.push(Fact::DocumentParentChanged);
    }
    let removed = changed_tags.iter().any(|tag| Some(*tag) != placement.tag_id);
    let added = placement.tag_id.is_some_and(|tag| !changed_tags.contains(&tag));
    if removed { facts.push(Fact::DocumentTagRemoved); }
    if added { facts.push(Fact::DocumentTagAdded); }
    if added || removed || previously_classified != (placement.at_root || placement.tag_id.is_some()) {
        facts.push(Fact::DocumentFolderChanged);
    }
    if let Some(tag) = placement.tag_id {
        assign_folder(db, user, id, tag).await?;
        if !changed_tags.contains(&tag) {
            changed_tags.push(tag);
        }
    }
    if let Some(parent) = parent {
        nesting::append(db, user, id, parent).await?;
    }
    if placement.at_root && !had_root {
        set_root(db, user, id, true).await?;
    }
    let sharing_changed = previous.reconcile(db, user, id).await?;
    stage_placements(db, user, &[id], false).await?;
    publish_change(
        db,
        user,
        changed_tags,
        std::iter::once(id)
            .chain(previous_parent)
            .chain(parent)
            .collect(),
        false,
        previous_parent.is_some()
            || parent.is_some()
            || previously_classified != (placement.at_root || placement.tag_id.is_some()),
        sharing_changed,
    )
    .await?;
    Ok(facts)
}

async fn set_root(
    db: &mut PgConnection,
    user: i32,
    id: Uuid,
    at_root: bool,
) -> Result<(), sqlx::Error> {
    if at_root {
        sqlx::query(
            "INSERT INTO public.document_list_positions(id,user_id,document_id,at_root)
             VALUES(gen_random_uuid(),$1,$2,true)
             ON CONFLICT (user_id,document_id) DO UPDATE SET at_root=true WHERE NOT document_list_positions.at_root",
        ).bind(user).bind(id).execute(&mut *db).await?;
    } else {
        sqlx::query(
            "UPDATE public.document_list_positions SET at_root=false
             WHERE user_id=$1 AND document_id=$2 AND at_root",
        )
        .bind(user)
        .bind(id)
        .execute(&mut *db)
        .await?;
    }
    Ok(())
}

async fn publish_change(
    db: &mut PgConnection,
    user: i32,
    mut tags: Vec<Uuid>,
    mut documents: Vec<Uuid>,
    mut catalogue: bool,
    mut list_changed: bool,
    sharing_changed: bool,
) -> Result<(), sqlx::Error> {
    if sharing_changed {
        websocket::notify(db, "document.invalidate", None, json!({})).await?;
    }
    tags.sort_unstable();
    tags.dedup();
    documents.sort_unstable();
    documents.dedup();
    if tags.len() + documents.len() > 100 {
        tags.clear();
        documents.clear();
        catalogue = true;
        list_changed = true;
    }
    websocket::notify(
        db,
        "document.classification",
        None,
        json!({
            "user_id":user, "tag_ids":tags, "document_ids":documents,
            "tags_changed":catalogue, "list_changed":list_changed
        }),
    )
    .await?;
    Ok(())
}
