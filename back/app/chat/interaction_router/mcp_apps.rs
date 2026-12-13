//! Reopen a published Chat view against its original account. Recheck the
//! journal and entitlements after discovery and after the provider round-trip.
use super::*;
use crate::{
    app::{
        chat::message_router::lock_chat_grant,
        messenger::{
            native_history::presentations::{self, Presentation},
            native_input,
        },
        services::external_mcp::{self, Account, chat},
    },
    core::{authorize, user::Actor},
};
use axum::extract::rejection::{JsonRejection, PathRejection};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

type Ids = (Uuid, Uuid, Uuid);
type ViewPath = Result<Path<Ids>, PathRejection>;

#[derive(Deserialize, Serialize)]
pub(super) struct Filter {
    arguments: Map<String, Value>,
}

fn invalid() -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        "Invalid Chat view request.",
    )
}

fn denied() -> ApiError {
    ApiError::new(StatusCode::FORBIDDEN, "Chat view access denied.")
}

fn missing() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "Chat view not found.")
}

pub(super) async fn open(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    path: ViewPath,
) -> Result<Json<Value>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, &["CHAT_SEND"]).await?;
    let Path(ids) = path.map_err(|_| invalid())?;
    Box::pin(view(&state, &actor, ids, None)).await
}

pub(super) async fn filter(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    path: ViewPath,
    body: Result<Json<Filter>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, &["CHAT_SEND"]).await?;
    let Path(ids) = path.map_err(|_| invalid())?;
    let Json(filter) = body.map_err(|_| invalid())?;
    if filter.arguments.len() > 16
        || serde_json::to_vec(&filter).map_err(|_| invalid())?.len() > 32_000
    {
        return Err(invalid());
    }
    Box::pin(view(
        &state,
        &actor,
        ids,
        Some(Value::Object(filter.arguments)),
    ))
    .await
}

async fn admit(
    state: &AppState,
    actor: &Actor,
    (room, message, id): Ids,
    read_html: bool,
) -> Result<(Presentation, Account), ApiError> {
    let mut db = state.pool.begin().await?;
    lock_chat_grant(&mut db, actor, "CHAT_SEND")
        .await?
        .ok_or_else(denied)?;
    let agent = direct_room_agent(&mut db, room, actor.user.id)
        .await?
        .ok_or_else(denied)?;
    if !lock_human_dialogue_for_role(&mut db, agent, actor.user.id, actor.role_id).await? {
        return Err(denied());
    }
    let target = native_input::text_target(&mut db, room, actor.user.id)
        .await
        .map_err(|_| ApiError::internal())?
        .ok_or_else(missing)?;
    if target.agent_id != agent
        || !native_input::channel_enabled(&mut db).await?
        || !native_input::target_enabled(&mut db, &target).await?
    {
        return Err(missing());
    }
    let item = presentations::find(&mut db, &target, message, id)
        .await?
        .ok_or_else(missing)?;
    let key = state.encryption.as_deref().ok_or_else(ApiError::internal)?;
    let account = chat::account(
        &mut db,
        key,
        agent,
        item.connection_id,
        item.service_id,
        &item.tool_name,
        item.resource_uri.as_deref().ok_or_else(missing)?,
        read_html,
    )
    .await?;
    db.commit().await?;
    Ok((item, account))
}

async fn view(
    state: &AppState,
    actor: &Actor,
    ids: Ids,
    arguments: Option<Value>,
) -> Result<Json<Value>, ApiError> {
    let read_html = arguments.is_none();
    let (item, mut account) = admit(state, actor, ids, read_html).await?;
    if !account.current() {
        let key = state.encryption.as_deref().ok_or_else(ApiError::internal)?;
        external_mcp::refresh(&state.pool, key, std::slice::from_ref(&account), None).await;
        let (current, refreshed) = admit(state, actor, ids, read_html).await?;
        if current != item || !refreshed.current() {
            return Err(denied());
        }
        account = refreshed;
    }
    let prepared = Box::pin(chat::prepare(
        &state.pool,
        account,
        &item.tool_name,
        item.resource_uri.as_deref().ok_or_else(missing)?,
        arguments.as_ref(),
    ))
    .await?;
    let (current, account) = admit(state, actor, ids, read_html).await?;
    if current != item || !account.current() {
        return Err(denied());
    }
    let response = Box::pin(prepared.request(&account)).await?;
    let (current, after) = admit(state, actor, ids, read_html).await?;
    if current != item || after != account || !after.current() {
        return Err(denied());
    }
    if read_html {
        Ok(Json(response))
    } else {
        presentations::table(response)
            .map(Json)
            .ok_or_else(|| ApiError::new(StatusCode::BAD_GATEWAY, "Invalid MCP table."))
    }
}
