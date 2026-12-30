use super::*;
use super::super::endpoints::{self as service, Edit, Models, Probe, Stored};

async fn begin_edit(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    id: Option<Uuid>,
    require_global: bool,
) -> Result<Option<Stored>, ApiError> {
    let mut tx = state.pool.begin().await?;
    write_scope(&mut tx, actor, headers, EDIT, require_global).await?;
    let row = service::stored(&mut tx, id, false).await?;
    tx.commit().await?;
    Ok(row)
}

async fn ensure_unchanged(
    tx: &mut Transaction<'_, Postgres>,
    id: Option<Uuid>,
    before: &Option<Stored>,
) -> Result<(), ApiError> {
    if &service::stored(tx, id, true).await? != before {
        return Err(ApiError::new(StatusCode::CONFLICT, "The Harness changed during verification."));
    }
    Ok(())
}

fn invalid_body() -> ApiError {
    ApiError::invalid_body("value_error", "Invalid Harness configuration")
}

pub(super) async fn probe(
    State(state): State<AppState>,
    AccountActor(actor): AccountActor,
    body: Result<Json<Probe>, JsonRejection>,
) -> Result<Json<Models>, ApiError> {
    let headers = account_language(&state, actor.user.language.as_deref()).await?;
    let id = body.as_ref().ok().and_then(|Json(data)| data.harness_id);
    let before = begin_edit(&state, &actor, &headers, id, false).await?;
    let Json(probe) = body.map_err(|_| invalid_body())?;
    let models = service::probe(&state, probe, before.as_ref()).await?;
    let mut tx = state.pool.begin().await?;
    write_scope(&mut tx, &actor, &headers, EDIT, false).await?;
    ensure_unchanged(&mut tx, id, &before).await?;
    tx.commit().await?;
    Ok(Json(models))
}

pub(super) async fn create(
    State(state): State<AppState>,
    AccountActor(actor): AccountActor,
    body: Result<Json<Edit>, JsonRejection>,
) -> Result<(StatusCode, Json<Entry>), ApiError> {
    Ok((StatusCode::CREATED, save_entry(&state, &actor, None, body).await?))
}

pub(super) async fn update(
    State(state): State<AppState>,
    AccountActor(actor): AccountActor,
    Path(id): Path<Uuid>,
    body: Result<Json<Edit>, JsonRejection>,
) -> Result<Json<Entry>, ApiError> {
    save_entry(&state, &actor, Some(id), body).await
}

async fn save_entry(
    state: &AppState,
    actor: &Actor,
    id: Option<Uuid>,
    body: Result<Json<Edit>, JsonRejection>,
) -> Result<Json<Entry>, ApiError> {
    let headers = account_language(state, actor.user.language.as_deref()).await?;
    let before = begin_edit(state, actor, &headers, id, id.is_some()).await?;
    let Json(edit) = body.map_err(|_| invalid_body())?;
    let prepared = edit.prepare(state, before.as_ref()).await?;
    let mut tx = state.pool.begin().await?;
    let scope = write_scope(&mut tx, actor, &headers, EDIT, id.is_some()).await?;
    ensure_unchanged(&mut tx, id, &before).await?;
    let id = prepared.save(&mut tx, before.as_ref(), actor.user.id).await?;
    let entry = catalogue::list(&mut tx, scope, false, Some(id)).await?
        .pop().ok_or_else(ApiError::internal)?;
    use crate::core::store::Invalidation;
    let invalidation = Invalidation::tables(&["harness_execution_configurations", "agents"]);
    invalidation.commit(tx).await?;
    Ok(Json(entry))
}
