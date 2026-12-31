use serde::{Deserialize, Serialize};
use sqlx::PgConnection;
use crate::core::{authorize, user::{PROFILE_COLUMNS, Profile, team}};

#[derive(Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Sort {
    #[default]
    Id,
    Email,
    DisplayName,
    IsActive,
    CreatedAt,
}

#[derive(Deserialize)]
pub(super) struct List {
    #[serde(default)]
    pub(super) skip: i64,
    #[serde(default = "page_size")]
    pub(super) limit: i64,
    pub(super) search: Option<String>,
    #[serde(default)]
    sort_by: Sort,
    pub(super) descending: Option<String>,
    pub(super) include_access: Option<String>,
    pub(super) role_id: Option<i32>,
    pub(super) team_id: Option<i32>,
    pub(super) is_active: Option<String>,
}

fn page_size() -> i64 {
    50
}

#[derive(Serialize)]
pub(super) struct ListEntry {
    #[serde(flatten)]
    user: Profile,
    #[serde(skip_serializing_if = "Option::is_none")]
    assignments: Option<Vec<authorize::Role>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    teams: Option<Vec<team::UserTeam>>,
}

/// Directory scope is evaluated once in the same repeatable-read snapshot
/// as the count, page and its optional access details.
pub(super) async fn page(
    db: &mut PgConnection,
    query: List,
    descending: bool,
    is_active: Option<bool>,
    show_roles: bool,
    show_teams: bool,
) -> Result<(i64, Vec<ListEntry>), sqlx::Error> {
    let search = query
        .search
        .filter(|s| !s.is_empty())
        .map(|s| format!("%{s}%"));
    let filter = "FROM users WHERE ($1::text IS NULL OR email ILIKE $1 OR display_name ILIKE $1)
        AND ($2::integer IS NULL OR EXISTS (SELECT FROM assignments a WHERE a.user_id=users.id AND a.role_id=$2 AND a.deleted_at IS NULL))
        AND ($3::integer IS NULL OR EXISTS (SELECT FROM team_users m JOIN agent_groups t ON t.id=m.team_id WHERE m.user_id=users.id AND t.id=$3 AND t.deleted_at IS NULL))
        AND ($4::boolean IS NULL OR is_active=$4)";
    let total: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT count(*) {filter}")))
        .bind(&search)
        .bind(query.role_id)
        .bind(query.team_id)
        .bind(is_active)
        .fetch_one(&mut *db)
        .await?;
    if query.skip >= total {
        return Ok((total, Vec::new()));
    }
    let sort = match query.sort_by {
        Sort::Id => "id",
        Sort::Email => "email",
        Sort::DisplayName => "display_name",
        Sort::IsActive => "is_active",
        Sort::CreatedAt => "created_at",
    };
    let order = if descending { "DESC" } else { "ASC" };
    let users: Vec<Profile> = sqlx::query_as(sqlx::AssertSqlSafe(format!("SELECT {PROFILE_COLUMNS} {filter} ORDER BY users.{sort} {order},users.id LIMIT $5 OFFSET $6")))
        .bind(&search).bind(query.role_id).bind(query.team_id).bind(is_active).bind(query.limit).bind(query.skip).fetch_all(&mut *db).await?;
    let ids: Vec<_> = users.iter().map(|user| user.id).collect();
    let mut roles = if show_roles && !ids.is_empty() {
        authorize::roles_for_users(db, &ids).await?
    } else {
        Default::default()
    };
    let mut teams = if show_teams && !ids.is_empty() {
        team::teams_for_users(db, &ids).await?
    } else {
        Default::default()
    };
    let result: Vec<_> = users
        .into_iter()
        .map(|user| ListEntry {
            assignments: show_roles.then(|| roles.remove(&user.id).unwrap_or_default()),
            teams: show_teams.then(|| teams.remove(&user.id).unwrap_or_default()),
            user,
        })
        .collect();
    Ok((total, result))
}
