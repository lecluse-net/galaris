//! The model picker may show aggregate capacity without publishing the
//! directory of users or other accounts' subscription status.

use super::*;
use crate::app::llm::provider_capacity;
use provider_admin::Provider;
use std::collections::HashMap;

#[derive(sqlx::FromRow)]
struct User {
    id: i32,
    display_name: Option<String>,
    email: String,
    is_active: bool,
}

fn summary(
    provider: &Provider,
    label: Option<&str>,
    active: bool,
    manage: bool,
) -> Result<Value, ApiError> {
    let staging = manage && provider.chatgpt_configured && provider.user_id.is_none();
    let connected = provider
        .oauth_credentials
        .as_ref()
        .is_some_and(|s| !s.is_empty());
    let status = if !connected {
        "not_connected"
    } else if active
        && provider.is_active
        && (provider.user_id.is_none() || provider.subscription_acknowledged)
    {
        "connected"
    } else {
        "disabled"
    };
    let mut row = json!({
        "provider_id": provider.id, "user_id": provider.user_id, "label": label,
        "connection_label": provider.configuration["connection_label"].as_str(),
        "status": status, "is_active": provider.is_active, "oauth_connected": connected,
        "updated_at": provider.updated_at, "can_stage_oauth": staging,
        "staging_acknowledged": staging && provider.subscription_acknowledged,
    });
    configured_models::normalize_dates(&mut row)?;
    Ok(row)
}

pub(super) async fn catalogue(
    state: &AppState,
    actor: &Actor,
    providers: &[Provider],
    mut items: Vec<Value>,
) -> Result<Json<Value>, ApiError> {
    let mut db = state.pool.acquire().await?;
    let manage = authorize::check_any_in(&mut *db, actor, PROVIDER_EDIT).await?;
    let show_others = manage || authorize::check_any_in(&mut *db, actor, PROVIDER_READ).await?;
    let requester = actor.user.id;
    let mut assigned = HashMap::new();
    let mut connections = Vec::new();
    for provider in providers
        .iter()
        .filter(|provider| provider.personal_present())
    {
        if let Some(owner) = provider.user_id {
            if owner == requester || show_others {
                assigned.insert(owner, provider);
            }
        } else if show_others {
            connections.push(summary(provider, None, true, manage)?);
        }
    }
    let active_count: i64 = sqlx::query_scalar("SELECT count(*) FROM public.users WHERE is_active")
        .fetch_one(&mut *db)
        .await?;
    let rows = sqlx::query_as::<_, User>(
        "SELECT id, NULLIF(display_name,'') AS display_name, email, is_active FROM public.users
        WHERE (is_active AND ($1 OR id=$2)) OR id=ANY($3) ORDER BY display_name, email",
    )
    .bind(manage)
    .bind(requester)
    .bind(assigned.keys().copied().collect::<Vec<_>>())
    .fetch_all(&mut *db)
    .await?;
    let mut users = Vec::new();
    for user in rows {
        let label = user
            .display_name
            .as_deref()
            .or_else(|| (user.id == requester).then_some(user.email.as_str()));
        if user.is_active && (manage || user.id == requester) {
            users.push(json!({"id":user.id, "label":label.map(str::to_owned).unwrap_or_else(||user.id.to_string())}));
        }
        if let Some(provider) = assigned.get(&user.id) {
            connections.push(summary(provider, label, user.is_active, manage)?);
        }
    }
    connections.sort_by_key(|row| row["user_id"] != requester);
    if let Some(chatgpt) = items.iter_mut().find(|row| row["code"] == CODEX) {
        chatgpt["chatgpt_connections"] = Value::Array(connections);
        chatgpt["chatgpt_max_concurrent_calls"] = json!(provider_capacity::limit(&mut db).await?);
    }
    for item in &mut items {
        if !item["connection"].is_null() {
            configured_models::normalize_dates(&mut item["connection"])?;
        }
        if item["code"] != CODEX {
            item["chatgpt_connections"] = Value::Null;
            item["chatgpt_max_concurrent_calls"] = Value::Null;
        }
    }
    Ok(Json(
        json!({"items":items, "users":users, "active_user_count":active_count}),
    ))
}
