//! Owner choices for document creation, independent of dialogue and sharing access.

use axum::{
    Json, Router,
    extract::{Query, State, rejection::QueryRejection},
    http::{HeaderMap, StatusCode},
    routing::get,
};
use caseless::Caseless;
use serde::{Deserialize, Serialize};

use crate::core::{
    authorize::check_any_in,
    http::{ApiError, AppState, localized},
    user::{Actor, PROFILE_COLUMNS, Profile},
};

pub(super) fn routes() -> Router<AppState> {
    Router::new().route("/api/documents/owner-options", get(owner_options))
}

#[derive(Deserialize)]
struct Filter {
    #[serde(default)]
    search: String,
}

#[derive(Serialize)]
struct OptionEntry {
    kind: &'static str,
    id: i32,
    label: String,
    subtitle: String,
    avatar_url: Option<String>,
    has_avatar: bool,
    is_current_user: bool,
}

#[derive(Serialize)]
struct OwnerOptions {
    agents: Vec<OptionEntry>,
    users: Vec<OptionEntry>,
}

fn fold(value: &str) -> String {
    value.chars().default_case_fold().collect()
}

async fn owner_options(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    query: Result<Query<Filter>, QueryRejection>,
) -> Result<Json<OwnerOptions>, ApiError> {
    let mut tx = state.pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
        .execute(&mut *tx)
        .await?;
    if !check_any_in(&mut *tx, &actor, &["DOCUMENT_EDIT", "DOCUMENT_ADMIN"]).await? {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            localized(
                &headers,
                [
                    "Document editing access required.",
                    "La modification des documents requiert un droit spécifique.",
                    "需要文档编辑权限。",
                ],
            ),
        ));
    }
    let invalid = || {
        ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            localized(
                &headers,
                [
                    "Invalid document owner search.",
                    "Recherche de propriétaire de document invalide.",
                    "无效的文档所有者搜索。",
                ],
            ),
        )
    };
    let Query(filter) = query.map_err(|_| invalid())?;
    if filter.search.chars().count() > 200 {
        return Err(invalid());
    }
    let search = fold(filter.search.trim());
    let current = actor.user.id;
    let all_agents = check_any_in(&mut *tx, &actor, &["AGENT_MANAGE_ALL"]).await?;
    let all_users = check_any_in(&mut *tx, &actor, &["DOCUMENT_ASSIGN_ALL_USERS"]).await?;

    let agents: Vec<(i32, String, String, String, bool)> = sqlx::query_as(
        "SELECT id,first_name,last_name,code,avatar IS NOT NULL FROM public.agents
         WHERE deleted_at IS NULL AND ($2 OR user_id=$1)",
    )
    .bind(current)
    .bind(all_agents)
    .fetch_all(&mut *tx)
    .await?;
    let user_sql =
        format!("SELECT {PROFILE_COLUMNS} FROM public.users WHERE is_active AND ($2 OR id=$1)");
    let users: Vec<Profile> = sqlx::query_as(&user_sql)
        .bind(current)
        .bind(all_users)
        .fetch_all(&mut *tx)
        .await?;
    tx.commit().await?;

    // The existing picker paginates locally. Filtering and sorting must not
    // silently drop selectable owners beyond the first page.
    let mut agents: Vec<_> = agents
        .into_iter()
        .filter_map(|(id, first, last, code, has_avatar)| {
            let name = format!("{first} {last}");
            let name = name.trim();
            let label = if name.is_empty() { &code } else { name }.to_owned();
            fold(&format!("{label} {code}"))
                .contains(&search)
                .then(|| OptionEntry {
                    kind: "agent",
                    id,
                    label,
                    subtitle: code,
                    avatar_url: None,
                    has_avatar,
                    is_current_user: false,
                })
        })
        .collect();
    let mut users: Vec<_> = users
        .into_iter()
        .filter_map(|user| {
            let display = user.display_name.as_deref().unwrap_or_default();
            let label = if display.trim().is_empty() {
                &user.email
            } else {
                display.trim()
            }
            .to_owned();
            fold(&format!("{display} {}", user.email))
                .contains(&search)
                .then(|| OptionEntry {
                    kind: "user",
                    id: user.id,
                    label,
                    subtitle: user.email,
                    avatar_url: user.avatar_url,
                    has_avatar: false,
                    is_current_user: user.id == current,
                })
        })
        .collect();
    agents.sort_by_cached_key(|owner| (fold(&owner.label), owner.id));
    users.sort_by_cached_key(|owner| (!owner.is_current_user, fold(&owner.label), owner.id));
    Ok(Json(OwnerOptions { agents, users }))
}
