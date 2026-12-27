//! HTTP request validation for remembered permissions.
use super::*;
use super::super::decisions as service;
use axum::{
    extract::{Path, rejection::JsonRejection},
    routing::{post, put},
};
use serde_json::json;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

type Tx<'a> = Transaction<'a, Postgres>;

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/api/messenger/permissions/{id}",
            put(change).delete(revoke),
        )
        .route("/api/messenger/permissions/{id}/answer", post(answer))
}

fn invalid() -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        "Invalid permission request",
    )
}

async fn begin<'a>(
    state: &'a AppState,
    actor: &Actor,
    headers: &HeaderMap,
    privilege: &'static str,
) -> Result<(Tx<'a>, bool), ApiError> {
    let mut db = state.pool.begin().await?;
    if privilege == "PERMISSION_DECIDE" {
        actor.lock_web_session(&mut db, headers).await?;
    }
    let mut codes = vec![privilege];
    if privilege == "PERMISSION_REVOKE" {
        codes.push("AGENT_MANAGE_ALL");
    }
    let grants = authorize::lock_granted_codes_in(&mut db, actor.user.id, actor.role_id, &codes).await?;
    if !grants.contains(privilege) {
        return Err(authorize::missing_privileges(headers, &[privilege]));
    }
    Ok((db, grants.contains("AGENT_MANAGE_ALL")))
}

#[derive(Deserialize)]
struct Change {
    allowed: Value,
}

async fn change(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    payload: Result<Json<Change>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let (mut db, _) = begin(&state, &actor, &headers, "PERMISSION_DECIDE").await?;
    let allowed = match payload.map_err(|_| invalid())?.0.allowed {
        Value::Bool(value) => value,
        Value::String(value) => query_flag(Some(&value))?.ok_or_else(invalid)?,
        Value::Number(value) if value.as_f64() == Some(1.) => true,
        Value::Number(value) if value.as_f64() == Some(0.) => false,
        _ => return Err(invalid()),
    };
    service::change(&mut db, id, actor.user.id, allowed).await?;
    db.commit().await?;
    Ok(Json(json!({"accepted":true})))
}

async fn revoke(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, ApiError> {
    let (mut db, global) = begin(&state, &actor, &headers, "PERMISSION_REVOKE").await?;
    service::revoke(&mut db, id, actor.user.id, global).await?;
    db.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct Answer {
    option_id: String,
}

async fn answer(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    payload: Result<Json<Answer>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let (mut db, _) = begin(&state, &actor, &headers, "PERMISSION_DECIDE").await?;
    let option = payload.map_err(|_| invalid())?.0.option_id;
    if option.trim().is_empty() || option.contains('\0') {
        return Err(invalid());
    }
    service::resolve(&mut db, id, actor.user.id, option.trim(), None).await?;
    db.commit().await?;
    Ok(Json(json!({"accepted":true})))
}
