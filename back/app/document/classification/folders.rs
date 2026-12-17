use std::collections::HashSet;

use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, Query, State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode},
    routing::{post, put},
};
use serde::{Deserialize, Deserializer, Serialize};

use super::*;
use crate::app::document::data_lifecycle::organization::{
    MAX_REQUEST_BYTES, validate_personal_icon,
};

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/documents/tags", post(create))
        .route("/api/documents/tags/{tag_id}", put(update).delete(remove))
        .route(
            "/api/documents/{document_id}/tags/{tag_id}",
            put(add).delete(unassign),
        )
        .layer(DefaultBodyLimit::max(MAX_REQUEST_BYTES))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Edit {
    name: String,
    parent_id: Option<Uuid>,
    #[serde(default, deserialize_with = "present")]
    icon: Option<Option<String>>,
}

fn present<'de, D: Deserializer<'de>>(data: D) -> Result<Option<Option<String>>, D::Error> {
    Option::deserialize(data).map(Some)
}

impl Edit {
    async fn checked(
        body: Result<Json<Self>, JsonRejection>,
        headers: &HeaderMap,
    ) -> Result<Self, ApiError> {
        let Json(mut edit) = body.map_err(|_| invalid_placement(headers))?;
        let name = edit.name.trim();
        if !(1..=100).contains(&name.chars().count()) || name.contains('\0') {
            return Err(invalid_placement(headers));
        }
        edit.name = name.to_owned();
        if let Some(icon) = edit.icon.take() {
            edit.icon =
                Some(validate_personal_icon(icon.map(|icon| icon.trim().to_owned())).await?);
        }
        Ok(edit)
    }
}

async fn create(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    body: Result<Json<Edit>, JsonRejection>,
) -> Result<Json<Tag>, ApiError> {
    write(state, actor, headers, None, body).await
}

async fn update(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    body: Result<Json<Edit>, JsonRejection>,
) -> Result<Json<Tag>, ApiError> {
    write(state, actor, headers, Some(id), body).await
}

async fn write(
    state: AppState,
    actor: Actor,
    headers: HeaderMap,
    id: Option<Uuid>,
    body: Result<Json<Edit>, JsonRejection>,
) -> Result<Json<Tag>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, ACCESS).await?;
    // Image decoding runs before acquiring the global sharing lock.
    let edit = Edit::checked(body, &headers).await?;
    let user = actor.user.id;
    let mut tx = tree_write(&state, &actor, &headers).await?;
    let mut seen: HashSet<_> = id.into_iter().collect();
    let mut cursor = edit.parent_id;
    let mut ancestor_icon = None;
    while let Some(parent) = cursor {
        if !seen.insert(parent) {
            return Err(invalid_placement(&headers));
        }
        let row = require_folder(&mut tx, user, parent, &headers).await?;
        if Some(parent) == edit.parent_id {
            ancestor_icon = row.icon;
        }
        cursor = row.parent_id;
    }
    let mut facts = Vec::new();
    let (tag, sharing_changed) = if let Some(id) = id {
        let old = require_folder(&mut tx, user, id, &headers).await?;
        let moving = old.parent_id != edit.parent_id;
        if moving { facts.push(Fact::FolderMoved); }
        if old.name != edit.name { facts.push(Fact::FolderRenamed); }
        if edit.icon.as_ref().is_some_and(|icon| icon != &old.icon) {
            facts.push(Fact::FolderIconChanged);
        }
        if !facts.is_empty() { facts.push(Fact::FolderUpdated); }
        let previous = if moving {
            Some(PlacementSnapshot::load(&mut tx, user).await?)
        } else {
            None
        };
        let position = if moving {
            next_position(&mut tx, user, edit.parent_id).await?
        } else {
            old.position
        };
        let tag = sqlx::query_as(
            "UPDATE public.document_tags SET name=$2,parent_id=$3,position=$4,icon=$5,
                    updated_at=now(),updated_by=$6
             WHERE id=$1 RETURNING id,name,parent_id,position,icon,memory_item_id",
        )
        .bind(id)
        .bind(edit.name)
        .bind(edit.parent_id)
        .bind(position)
        .bind(edit.icon.unwrap_or(old.icon))
        .bind(user)
        .fetch_one(&mut *tx)
        .await?;
        let sharing_changed = if let Some(previous) = previous {
            previous
                .reconcile_tree(&mut tx, user, &[], &[id], &HashSet::new())
                .await?
        } else {
            false
        };
        (tag, sharing_changed)
    } else {
        facts.push(Fact::FolderCreated);
        let previous = if edit.parent_id.is_some() {
            Some(PlacementSnapshot::load(&mut tx, user).await?)
        } else {
            None
        };
        let position = next_position(&mut tx, user, edit.parent_id).await?;
        let icon = edit.icon.unwrap_or_else(|| {
            let (kind, color) = ancestor_icon.as_deref()?.split_once(':')?;
            matches!(kind, "folder" | "folder-open").then(|| format!("folder:{color}"))
        });
        let tag: Tag = sqlx::query_as(
            "WITH config AS (
               INSERT INTO public.share_configs(id,resource_kind)
               VALUES(gen_random_uuid(),'document') RETURNING id
             )
             INSERT INTO public.document_tags(id,user_id,name,parent_id,position,icon,share_id,share_kind,created_by)
             SELECT gen_random_uuid(),$1,$2,$3,$4,$5,id,'document',$1 FROM config
             RETURNING id,name,parent_id,position,icon,memory_item_id",
        ).bind(user).bind(edit.name).bind(edit.parent_id).bind(position).bind(icon)
            .fetch_one(&mut *tx).await?;
        let sharing_changed = if let Some(previous) = previous {
            previous
                .reconcile_tree(&mut tx, user, &[], &[tag.id], &HashSet::new())
                .await?
        } else {
            false
        };
        (tag, sharing_changed)
    };
    stage_placements(&mut tx, user, &[], true).await?;
    publish_change(&mut tx, user, vec![], vec![], true, false, sharing_changed).await?;
    crate::core::events::commit(tx, facts).await?;
    Ok(Json(tag))
}

#[derive(Deserialize)]
struct Confirmation {
    confirmed: Option<String>,
}

#[derive(Serialize)]
struct Removed {
    deleted: bool,
    tag_count: usize,
    document_count: usize,
}

async fn remove(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Query(input): Query<Confirmation>,
) -> Result<Json<Removed>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, ACCESS).await?;
    let user = actor.user.id;
    let mut tx = tree_write(&state, &actor, &headers).await?;
    require_folder(&mut tx, user, id, &headers).await?;
    // A recursive set keeps legacy cycles finite and never crosses accounts.
    let branch: Vec<Uuid> = sqlx::query_scalar(
        "WITH RECURSIVE tree(id) AS (
           SELECT $1::uuid
           UNION SELECT t.id FROM public.document_tags t JOIN tree p ON p.id=t.parent_id
           WHERE t.user_id=$2 AND t.deleted_at IS NULL
         ) SELECT id FROM tree",
    )
    .bind(id)
    .bind(user)
    .fetch_all(&mut *tx)
    .await?;
    let documents: Vec<Uuid> = sqlx::query_scalar(
        "SELECT DISTINCT document_id FROM public.document_tag_assignments WHERE tag_id=ANY($1)",
    )
    .bind(&branch)
    .fetch_all(&mut *tx)
    .await?;
    let mut response = Removed {
        deleted: false,
        tag_count: branch.len(),
        document_count: documents.len(),
    };
    if crate::core::http::query_flag(input.confirmed.as_deref())?.unwrap_or_default()
        || (branch.len() == 1 && documents.is_empty()) {
        let previous = PlacementSnapshot::load(&mut tx, user).await?;
        sqlx::query(
            "DELETE FROM public.document_tag_assignments a USING public.document_tags t
             WHERE a.tag_id=t.id AND t.user_id=$1 AND a.document_id=ANY($2)",
        )
        .bind(user)
        .bind(&documents)
        .execute(&mut *tx)
        .await?;
        // Project the future graph before soft-deleting the branch. Old policies
        // remain available here to distinguish inherited grants from own intent.
        let retired = branch.iter().copied().collect();
        let sharing_changed = previous
            .reconcile_tree(&mut tx, user, &documents, &branch, &retired)
            .await?;
        sqlx::query(
            "UPDATE public.document_tags SET deleted_at=now(),deleted_by=$1
             WHERE user_id=$1 AND id=ANY($2)",
        )
        .bind(user)
        .bind(&branch)
        .execute(&mut *tx)
        .await?;
        stage_placements(&mut tx, user, &documents, true).await?;
        let list_changed = !documents.is_empty();
        publish_change(
            &mut tx,
            user,
            vec![],
            documents,
            true,
            list_changed,
            sharing_changed,
        )
        .await?;
        response.deleted = true;
    }
    Fact::FolderDeleted.commit_if(tx, response.deleted).await?;
    Ok(Json(response))
}

async fn add(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path((document, tag)): Path<(Uuid, Uuid)>,
) -> Result<StatusCode, ApiError> {
    assign(state, actor, headers, document, tag, false).await
}

async fn unassign(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path((document, tag)): Path<(Uuid, Uuid)>,
) -> Result<StatusCode, ApiError> {
    assign(state, actor, headers, document, tag, true).await
}

async fn assign(
    state: AppState,
    actor: Actor,
    headers: HeaderMap,
    document: Uuid,
    tag: Uuid,
    remove: bool,
) -> Result<StatusCode, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, ACCESS).await?;
    let user = actor.user.id;
    let mut tx = tree_write(&state, &actor, &headers).await?;
    require_document(&mut tx, &actor, &headers, document).await?;
    require_folder(&mut tx, user, tag, &headers).await?;
    let previous = PlacementSnapshot::load(&mut tx, user).await?;
    let mut changed_documents = vec![document];
    let mut facts = Vec::new();
    if remove {
        let deleted = sqlx::query(
            "DELETE FROM public.document_tag_assignments WHERE tag_id=$1 AND document_id=$2",
        )
        .bind(tag)
        .bind(document)
        .execute(&mut *tx)
        .await?;
        if deleted.rows_affected() > 0 {
            facts.extend([Fact::DocumentTagRemoved, Fact::DocumentFolderChanged]);
        }
    } else {
        if let Some(parent) = clear_parent(&mut tx, user, document).await? {
            changed_documents.push(parent);
            facts.push(Fact::DocumentParentChanged);
        }
        set_root(&mut tx, user, document, false).await?;
        if assign_folder(&mut tx, user, document, tag).await? {
            facts.extend([Fact::DocumentTagAdded, Fact::DocumentFolderChanged]);
        }
    }
    let changed = previous.reconcile(&mut tx, user, document).await?;
    stage_placements(&mut tx, user, &[document], false).await?;
    publish_change(
        &mut tx,
        user,
        vec![tag],
        changed_documents,
        false,
        true,
        changed,
    )
    .await?;
    crate::core::events::commit(tx, facts).await?;
    Ok(StatusCode::NO_CONTENT)
}
