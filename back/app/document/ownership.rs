//! Transfer a Document while preserving the editing principal and rebuilding sharing.

use axum::{
    Json, Router,
    extract::{Path, State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode},
    routing::patch,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction, types::Json as DbJson};
use uuid::Uuid;

use crate::{
    app::share::{Kind, Principal},
    core::{
        authorize,
        http::{ApiError, AppState},
        user::Actor,
        websocket,
    },
};

use super::{
    data_lifecycle::{native_edit::normalize_keywords, scoped_transaction},
    managed_write,
    manager_projection::{DocumentOwner, OwnerTransfer, transfer_documents},
};

mod batch;
#[cfg(test)]
mod tests;

const EDIT: &[&str] = &["DOCUMENT_EDIT", "DOCUMENT_ADMIN"];

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/documents/{document_id}/owner", patch(change_owner))
        .merge(batch::routes())
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum OwnerKind {
    User,
    Agent,
}

#[derive(Deserialize)]
struct Update {
    expected_revision: i32,
    expected_lock_version: Option<i32>,
    kind: OwnerKind,
    id: i32,
    keywords: Option<Vec<String>>,
}

impl Update {
    fn checked(mut self) -> Result<Self, ApiError> {
        if self.id < 1
            || self.expected_revision < 1
            || self
                .expected_lock_version
                .is_some_and(|version| version < 1)
            || self.keywords.is_some() && self.expected_lock_version.is_none()
        {
            return Err(invalid("Invalid document owner or version."));
        }
        self.keywords = self.keywords.map(normalize_keywords).transpose()?;
        Ok(self)
    }
}

#[derive(sqlx::FromRow)]
struct Head {
    id: Uuid,
    revision: i32,
    lock_version: i32,
    owner_user_id: Option<i32>,
    owner_agent_id: Option<i32>,
    agent_manager: Option<i32>,
    live_agent: bool,
    goal_managed: bool,
    keywords: DbJson<Vec<String>>,
}

impl Head {
    fn owned_by(&self, user: i32, global: bool) -> bool {
        self.owner_user_id == Some(user)
            || self.live_agent && (global || self.agent_manager == Some(user))
    }

    fn same_owner(&self, requested: &Update) -> bool {
        match requested.kind {
            OwnerKind::User => {
                self.owner_user_id == Some(requested.id) && self.owner_agent_id.is_none()
            }
            OwnerKind::Agent => {
                self.owner_agent_id == Some(requested.id) && self.owner_user_id.is_none()
            }
        }
    }

    fn check_version(&self, update: &Update) -> Result<(), ApiError> {
        if update.expected_revision != self.revision
            || update
                .expected_lock_version
                .is_some_and(|version| version != self.lock_version)
        {
            return Err(conflict());
        }
        Ok(())
    }

    fn prepare(
        self,
        update: Update,
        next: DocumentOwner,
        editor: Principal,
    ) -> Result<Option<Prepared>, ApiError> {
        let owner_changed = !self.same_owner(&update);
        if owner_changed && self.goal_managed {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "The owner of a Goal document is controlled by its Goal.",
            ));
        }
        let keywords = update
            .keywords
            .filter(|keywords| *keywords != self.keywords.0);
        if !owner_changed && keywords.is_none() {
            return Ok(None);
        }
        if self.lock_version == i32::MAX {
            return Err(conflict());
        }
        Ok(Some(Prepared {
            id: self.id,
            previous_version: self.lock_version,
            keywords,
            transfer: owner_changed.then_some(OwnerTransfer {
                document: self.id,
                previous_manager: self.owner_user_id.or(self.agent_manager),
                owner: next,
                editor: Some(editor),
            }),
        }))
    }
}

struct Prepared {
    id: Uuid,
    previous_version: i32,
    keywords: Option<Vec<String>>,
    transfer: Option<OwnerTransfer>,
}

#[derive(Serialize)]
struct Stamp<'a> {
    id: Uuid,
    previous_version: i32,
    keywords: Option<&'a [String]>,
}

async fn apply_changes(
    db: &mut sqlx::PgConnection,
    user: i32,
    prepared: &[Prepared],
) -> Result<(), sqlx::Error> {
    let transfers: Vec<_> = prepared
        .iter()
        .filter_map(|change| change.transfer)
        .collect();
    transfer_documents(db, &transfers).await?;
    let stamps: Vec<_> = prepared
        .iter()
        .map(|change| Stamp {
            id: change.id,
            previous_version: change.previous_version,
            keywords: change.keywords.as_deref(),
        })
        .collect();
    let updated = sqlx::query(
        "UPDATE public.documents d SET keywords=COALESCE(r.keywords,d.keywords),
                lock_version=greatest(d.lock_version,r.previous_version+1),
                updated_at=clock_timestamp(),updated_by=$2
         FROM jsonb_to_recordset($1::jsonb) AS r(id uuid,previous_version integer,keywords jsonb)
         WHERE d.id=r.id",
    )
    .bind(DbJson(stamps))
    .bind(user)
    .execute(db)
    .await?;
    if updated.rows_affected() != prepared.len() as u64 {
        return Err(sqlx::Error::RowNotFound);
    }
    Ok(())
}

async fn change_owner(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    body: Result<Json<Update>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let Json(update) = body.map_err(|_| invalid("Invalid document ownership update."))?;
    let update = update.checked()?;
    let update_keywords = update.keywords.is_some();
    let mut tx = scoped_transaction(&state, &actor, &headers, EDIT, true).await?;
    let (output, change) = change_in(&mut tx, &actor, id, update).await?;
    // Same-owner keyword submissions use the ordinary metadata update
    // contract, including observer refreshes when normalization is a no-op.
    let refresh = change.is_some() || update_keywords;
    let transfer = change.as_ref().is_some_and(|change| change.transfer.is_some());
    if refresh {
        super::realtime::publish_update(&mut tx, id).await?;
    }
    if transfer {
        websocket::notify(&mut tx, "document.invalidate", None, json!({})).await?;
    }
    crate::core::events::Fact::DocumentOwnerChanged.commit_if(tx, transfer).await?;
    if refresh {
        super::after_document_updates(&state.pool, &[id], actor.user.id).await;
    }
    if transfer && change.is_some_and(|change| change.keywords.is_some())
        && crate::app::memory::enqueue_document_projection(&state.pool, id).await.is_err()
    {
        tracing::warn!("Memory Document owner keyword observer failed");
    }
    Ok(Json(output))
}

async fn change_in(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    id: Uuid,
    update: Update,
) -> Result<(Value, Option<Prepared>), ApiError> {
    let head: Head = sqlx::query_as(
        "SELECT d.id,d.revision,d.lock_version,d.owner_user_id,d.owner_agent_id,d.keywords,
                a.user_id AS agent_manager,a.id IS NOT NULL AS live_agent,
                COALESCE(d.metadata->>'goal_document_kind' IN ('description','tracking'),false) AS goal_managed
         FROM public.documents d
         JOIN public.share_configs s ON s.id=d.share_id AND s.resource_kind='document'
         LEFT JOIN public.agents a ON a.id=d.owner_agent_id AND a.deleted_at IS NULL
         WHERE d.id=$1 AND d.deleted_at IS NULL AND s.deleted_at IS NULL FOR UPDATE OF d,s",
    )
    .bind(id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(denied)?;
    let writer = managed_write::find(tx, actor, id, true)
        .await?
        .ok_or_else(denied)?;
    if !head.owned_by(actor.user.id, writer.global)
        && !authorize::lock_any(tx, actor.user.id, actor.role_id, &["DOCUMENT_ADMIN"]).await?
    {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "Only the document owner can transfer ownership.",
        ));
    }
    let next = recipient(tx, actor, &writer, update.kind, update.id).await?;
    head.check_version(&update)?;
    let editor = writer
        .agent
        .map_or((Kind::User, writer.user), |id| (Kind::Agent, id));
    let Some(change) = head.prepare(update, next, editor)? else {
        return Ok((writer.public(tx, id).await?, None));
    };
    apply_changes(tx, actor.user.id, std::slice::from_ref(&change)).await?;
    let output = writer.public(tx, id).await?;
    Ok((output, Some(change)))
}

async fn recipient(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    writer: &managed_write::Writer,
    kind: OwnerKind,
    id: i32,
) -> Result<DocumentOwner, ApiError> {
    match kind {
        OwnerKind::Agent => {
            let manager = sqlx::query_scalar(
                "SELECT user_id FROM public.agents WHERE id=$1 AND deleted_at IS NULL
                 AND ($2 OR user_id=$3) FOR SHARE",
            )
            .bind(id)
            .bind(writer.global)
            .bind(actor.user.id)
            .fetch_optional(&mut **tx)
            .await?
            .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Agent not found"))?;
            Ok(DocumentOwner::Agent { id, manager })
        }
        OwnerKind::User => {
            if id != actor.user.id
                && !authorize::lock_any(
                    tx,
                    actor.user.id,
                    actor.role_id,
                    &["DOCUMENT_ASSIGN_ALL_USERS"],
                )
                .await?
            {
                return Err(ApiError::new(StatusCode::FORBIDDEN, "User owner denied"));
            }
            sqlx::query_scalar("SELECT id FROM public.users WHERE id=$1 AND is_active FOR SHARE")
                .bind(id)
                .fetch_optional(&mut **tx)
                .await?
                .map(DocumentOwner::User)
                .ok_or_else(|| invalid("User owner not found."))
        }
    }
}

fn invalid(message: &'static str) -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, message)
}

fn denied() -> ApiError {
    ApiError::new(StatusCode::FORBIDDEN, "Document write access denied.")
}

fn conflict() -> ApiError {
    ApiError::new(
        StatusCode::CONFLICT,
        "The document changed while ownership was being edited; reload and retry.",
    )
}
