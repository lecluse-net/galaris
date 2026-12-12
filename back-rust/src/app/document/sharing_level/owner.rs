//! Compatibility API for an explicitly selected owner Agent. Unlike the
//! sharing editor, this endpoint never substitutes a human administrator.
use super::*;

pub(in crate::app::document) fn routes() -> Router<AppState> {
    Router::new().route(
        "/api/documents/{document_id}/grants/{agent_id}",
        put(add).delete(remove),
    )
}

#[derive(Deserialize)]
struct OwnerQuery {
    owner_agent_id: i32,
}

async fn add(
    AxumState(state): AxumState<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(pair): Path<(Uuid,i32)>,
    query: Result<Query<OwnerQuery>, QueryRejection>,
    body: Result<Json<AgentGrant>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let Json(update) = body.map_err(|_| invalid("Invalid document grant"))?;
    if update.expected_lock_version.is_some_and(|version| version < 1) {
        return Err(invalid("Invalid document version"));
    }
    // The historical endpoint validates the optional version but applies
    // the current owner's serialized grant, like share_document.
    apply(state, actor, headers, pair, query, Some(update.can_write)).await
}

async fn remove(
    AxumState(state): AxumState<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(pair): Path<(Uuid,i32)>,
    query: Result<Query<OwnerQuery>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    apply(state, actor, headers, pair, query, None).await
}

async fn apply(
    state: AppState,
    actor: Actor,
    headers: HeaderMap,
    (id, target): (Uuid,i32),
    query: Result<Query<OwnerQuery>, QueryRejection>,
    grant: Option<bool>,
) -> Result<Json<Value>, ApiError> {
    let Query(query) = query.map_err(|_| invalid("Invalid owner agent"))?;
    let owner = query.owner_agent_id;
    if owner < 1 {
        return Err(invalid("Invalid owner agent"));
    }
    let mut tx = scoped_transaction(&state, &actor, &headers, EDIT, true).await?;
    let writer = managed_write::Writer {
        user: actor.user.id,
        agent: Some(owner),
        global: authorize::lock_any(&mut tx, actor.user.id, actor.role_id, &["AGENT_MANAGE_ALL"]).await?,
        process_admin: false,
    };
    require_managed_agent(&mut tx, &writer, owner).await?;
    require_managed_agent(&mut tx, &writer, target).await?;
    let (actual, version, manager): (Option<i32>, i32, Option<i32>) = sqlx::query_as(
        "SELECT d.owner_agent_id,d.lock_version,a.user_id
         FROM public.documents d JOIN public.share_configs s ON s.id=d.share_id
         LEFT JOIN public.agents a ON a.id=d.owner_agent_id
         WHERE d.id=$1 AND d.deleted_at IS NULL AND s.deleted_at IS NULL AND s.resource_kind='document'
         FOR UPDATE OF d,s"
    ).bind(id).fetch_optional(&mut *tx).await?.ok_or_else(unavailable)?;
    if actual != Some(owner) {
        return Err(denied());
    }
    if owner == target || version == i32::MAX {
        return Err(conflict());
    }
    let effect = change_document_agent_grant(&mut tx, id, manager, target, grant)
        .await.map_err(update_error)?;
    let changed = grant.is_some() || effect.intent_changed;
    if changed {
        advance_version(&mut tx, writer.user, id, version).await?;
    }
    finish_public_response(&state, tx, id, &writer, changed || effect.projection_changed).await
}
