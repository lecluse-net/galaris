//! Dataset commands use the same direct intent and effective tree as Documents.
use super::super::{
    manager_projection::{
        DocumentOwner, OwnerTransfer, SharingEdit, edit_document_intent, transfer_documents,
    },
    realtime, sharing_level,
};
use super::*;
use crate::app::{
    agent::share_directory::directory,
    share::{Kind, Level, Policy, SingleGrantUpdate, Update, UpdateError},
};
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Grant {
    kind: Kind,
    principal: i32,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    can_write: Option<bool>,
    expected_lock_version: i32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Transfer {
    kind: Kind,
    principal: i32,
    expected_lock_version: i32,
}

pub(crate) enum Change {
    Grant(Grant),
    Replace(Update),
    Transfer(Transfer),
}

fn version_conflict() -> ApiError {
    conflict("Dataset sharing changed; reload before updating")
}

async fn target(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    rights: &access::Access,
    requested: &Transfer,
) -> Result<DocumentOwner, ApiError> {
    let denied = || forbidden("Dataset owner is outside the current management scope");
    let id = requested.principal;
    match requested.kind {
        Kind::Agent => {
            let manager = crate::app::agent::lock_managed_manager(tx, id, actor.user.id, rights.global)
                .await?.ok_or_else(denied)?;
            Ok(DocumentOwner::Agent { id, manager })
        }
        Kind::User if rights.admin || id == actor.user.id => {
            crate::core::user::lock_active(tx, id)
                .await?
                .map(DocumentOwner::User)
                .ok_or_else(denied)
        }
        _ => Err(denied()),
    }
}

fn sharing_error(error: UpdateError) -> ApiError {
    match error {
        UpdateError::NotManager => unavailable(),
        UpdateError::Conflict => version_conflict(),
        UpdateError::UnknownRecipient => {
            ApiError::new(StatusCode::NOT_FOUND, "Collaborator not found")
        }
        UpdateError::Invalid(message) => invalid(message),
        UpdateError::Database(cause) => cause.into(),
    }
}

pub(super) async fn levels(
    db: &mut PgConnection,
    row: &Dataset,
    levels: (Option<i32>, Option<i32>),
) -> Result<(), ApiError> {
    let manager = match (row.owner_user_id, row.owner_agent_id) {
        (None, Some(agent)) => crate::app::agent::manager(&mut *db, agent).await?,
        (user, _) => user,
    };
    super::super::manager_projection::set_document_access_levels(
        db, row.id, manager, levels.0, levels.1,
    )
    .await
    .map_err(sharing_error)
}

pub(crate) async fn apply(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    id: Uuid,
    change: Change,
) -> Result<(), ApiError> {
    let (version, valid) = match &change {
        Change::Grant(g) => (g.expected_lock_version, g.principal > 0),
        Change::Transfer(t) => (
            t.expected_lock_version,
            t.principal > 0 && t.kind != Kind::Team,
        ),
        Change::Replace(update) => {
            let teams = update.grants.iter().any(|g| g.kind == Kind::Team);
            (
                update.expected_lock_version,
                update.grants.iter().all(|g| g.id > 0)
                    && !(update.level == Level::Private && teams
                        || update.level == Level::Groups && !teams),
            )
        }
    };
    if version < 1 || !valid {
        return Err(invalid("Invalid Dataset sharing request"));
    }
    let mut tx = transaction(state, actor, headers, true).await?;
    let (row, rights) = sharing_reads::context(&mut tx, actor, id, sharing_reads::View::Change).await?;
    if !row.can_manage {
        return Err(unavailable());
    }
    if let Change::Grant(g) = &change {
        if row.read_only {
            return Err(forbidden("A read-only Dataset cannot be reshared"));
        }
        if row.owner() == Some((g.kind, g.principal)) {
            return Err(invalid("The owner already has access"));
        }
    } else if !row.can_write {
        return Err(unavailable());
    }
    if version != row.lock_version || version == i32::MAX {
        return Err(version_conflict());
    }
    let manager = row.manager;
    match change {
        Change::Transfer(t) => {
            let next = target(&mut tx, actor, &rights, &t).await?;
            let previous = row.owner().ok_or_else(unavailable)?;
            if previous == next.principal() {
                tx.commit().await?;
                return Ok(());
            }
            transfer_documents(
                &mut tx,
                &[OwnerTransfer {
                    document: id,
                    previous_manager: manager,
                    owner: next,
                    editor: Some(previous),
                }],
            )
            .await?;
        }
        edit => {
            let edit = match edit {
                Change::Grant(g) => SharingEdit::SetGrant(SingleGrantUpdate {
                    kind: g.kind,
                    id: g.principal,
                    can_write: g.can_write,
                    expected_lock_version: version,
                }),
                Change::Replace(update) => SharingEdit::Replace(update),
                Change::Transfer(_) => unreachable!(),
            };
            let policy = Policy::read(&mut tx, row.share_id, "document")
                .await?
                .ok_or_else(unavailable)?;
            let candidates = directory(&mut tx).await?;
            let current = policy.state(&candidates, row.owner(), true, version);
            edit_document_intent(&mut tx, id, manager, &current, edit)
                .await
                .map_err(sharing_error)?;
        }
    }
    sharing_level::advance_version(&mut tx, actor.user.id, id, version).await?;
    realtime::publish_update(&mut tx, id).await?;
    websocket::notify(&mut tx, "document.invalidate", None, json!({})).await?;
    tx.commit().await?;
    Ok(())
}

// The single-grant command returns the legacy raw grants, unlike the level
// editor. Reauthorize after commit since the caller may have revoked access.
pub(crate) async fn grants(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    id: Uuid,
) -> Result<Value, ApiError> {
    let mut tx = transaction(state, actor, headers, false).await?;
    let rights = permissions(&mut tx, actor, id, false).await?;
    let result = sqlx::query_scalar(
        "SELECT jsonb_build_object('lock_version', d.lock_version,
            'global_access', s.global_access, 'group_access', s.group_access,
            'can_manage', $2::boolean, 'grants', COALESCE((
                SELECT jsonb_agg(jsonb_build_object('id',g.id,'agent_id',g.agent_id,
                    'user_id',g.user_id,'team_id',g.team_id,'can_write',g.can_write))
                FROM public.share_grants g WHERE g.share_id=d.share_id
            ),'[]'::jsonb))
         FROM public.documents d JOIN public.share_configs s ON s.id=d.share_id WHERE d.id=$1",
    )
    .bind(id)
    .bind(rights.can_manage)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(result)
}
