use axum::{Json, Router, extract::State, http::StatusCode, response::Response, routing::post};
use serde::Deserialize;

use crate::core::{
    http::{ApiError, AppState, localized},
    user::{self, SessionClaims, SigningAccount, sessions::{SessionUser, signed_access, token_response}},
};

pub fn identity_routes() -> Router<AppState> {
    user::routes(SessionClaims(|db, id, selected| {
        Box::pin(super::role_claim(db, id, selected))
    }))
}

pub(super) fn role_routes() -> Router<AppState> {
    Router::new().route("/api/authorize/switch-role", post(switch_role))
}

#[derive(Deserialize)]
struct SwitchRole {
    role_id: i32,
}

async fn switch_role(
    State(state): State<AppState>,
    SigningAccount(actor, headers, key): SigningAccount,
    body: Result<Json<SwitchRole>, axum::extract::rejection::JsonRejection>,
) -> Result<Response, ApiError> {
    let SwitchRole { role_id } = user::accounts::input(body)?;
    let mut tx = state.pool.begin().await?;
    actor.lock_web_session(&mut tx, &headers).await?;
    let role = super::lock_role_claim(&mut tx, actor.user.id, role_id).await?
        .ok_or_else(|| ApiError::new(StatusCode::FORBIDDEN, localized(&headers,
            ["You do not have this role", "Ce rôle ne vous est pas attribué", "您没有此角色"])))?;
    let user = SessionUser {
        id: actor.user.id,
        email: actor.user.email,
        display_name: actor.user.display_name,
        auth_version: actor.auth_version,
        is_active: true,
    };
    let access = signed_access(&user, Some(role), actor.session_family.as_deref(), &key)?;
    tx.commit().await?;
    Ok(token_response(access))
}
