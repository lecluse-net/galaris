//! Human directory. Scope and eligibility are evaluated on each read. A name,
//! email or avatar URL can be private even when the caller can see the user ID.
use std::{collections::{HashMap, HashSet}, sync::Arc};

use serde::{Deserialize, Serialize};
use sqlx::{FromRow, PgConnection, PgExecutor, types::Json as SqlJson};

use super::{PROFILE_COLUMNS, Profile};
use crate::core::{authorize, http::ApiError, user::team};

static USERS: crate::core::store::Snapshot<HashMap<i32, Arc<Profile>>> =
    crate::core::store::Snapshot::new(&["users"]);

/// Directory metadata only. The caller authorizes the read before loading it.
/// Credentials, active grants and session state use their own live readers.
pub(crate) async fn get(pool: &sqlx::PgPool, id: i32) -> Result<Option<Arc<Profile>>, sqlx::Error> {
    let users = USERS.get(pool, || async {
        let rows = sqlx::query_as::<_, Profile>(sqlx::AssertSqlSafe(format!(
            "SELECT {PROFILE_COLUMNS} FROM public.users"
        ))).fetch_all(pool).await?;
        Ok::<_, sqlx::Error>(rows.into_iter().map(|row| (row.id, Arc::new(row))).collect())
    }).await?;
    Ok(users.get(&id).cloned())
}

pub(crate) async fn profile(db: impl PgExecutor<'_>, id: i32) -> Result<Profile, ApiError> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {PROFILE_COLUMNS} FROM public.users WHERE id=$1"
    )))
    .bind(id)
    .fetch_optional(db)
    .await?
    .ok_or_else(super::accounts::missing)
}

pub(crate) async fn is_active(db: &mut PgConnection, id: i32) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar("SELECT EXISTS(SELECT FROM public.users WHERE id=$1 AND is_active)")
        .bind(id)
        .fetch_one(db)
        .await
}

/// Team managers can also be invited before their first sign-in.
pub(crate) async fn lock_member_eligibility(
    db: &mut PgConnection,
    id: i32,
) -> Result<Option<bool>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT is_active OR invitation_pending FROM public.users WHERE id=$1 FOR SHARE",
    )
    .bind(id)
    .fetch_optional(db)
    .await
}

pub(crate) async fn active_ids(
    db: &mut PgConnection,
    ids: &[i32],
) -> Result<HashSet<i32>, sqlx::Error> {
    if ids.is_empty() {
        return Ok(HashSet::new());
    }
    let rows = sqlx::query_scalar("SELECT id FROM public.users WHERE id=ANY($1) AND is_active")
        .bind(ids)
        .fetch_all(db)
        .await?;
    Ok(rows.into_iter().collect())
}

/// Protect an existing foreign key, including for a disabled account. No
/// activity or authorization is implied by the existence of that account.
pub(crate) async fn lock_reference(
    db: &mut PgConnection,
    id: i32,
) -> Result<Option<i32>, sqlx::Error> {
    sqlx::query_scalar("SELECT id FROM public.users WHERE id=$1 FOR KEY SHARE")
        .bind(id)
        .fetch_optional(db)
        .await
}

/// Pin an active resource owner for the caller's transaction.
pub(crate) async fn lock_active(
    db: &mut PgConnection,
    id: i32,
) -> Result<Option<i32>, sqlx::Error> {
    sqlx::query_scalar("SELECT id FROM public.users WHERE id=$1 AND is_active FOR SHARE")
        .bind(id)
        .fetch_optional(db)
        .await
}

/// Lock owners in the same order irrespective of the incoming resource order.
pub(crate) async fn lock_active_many(
    db: &mut PgConnection,
    ids: &[i32],
) -> Result<Vec<i32>, sqlx::Error> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_scalar(
        "SELECT id FROM public.users WHERE id=ANY($1) AND is_active ORDER BY id FOR SHARE",
    )
    .bind(ids)
    .fetch_all(db)
    .await
}

/// Unlike an owner lookup, a credential check excludes pending invitations.
pub(crate) async fn lock_auth_version(
    db: &mut PgConnection,
    id: i32,
) -> Result<Option<i32>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT auth_version FROM public.users
         WHERE id=$1 AND is_active AND NOT invitation_pending FOR SHARE",
    )
    .bind(id)
    .fetch_optional(db)
    .await
}

/// An existing editor can still be attributed after deactivation. The
/// requester must be active, even when both identities are the same.
pub(crate) async fn lock_requester_and_editor(
    db: &mut PgConnection,
    requester: i32,
    editor: i32,
) -> Result<bool, sqlx::Error> {
    let rows = sqlx::query_scalar::<_, i32>(
        "SELECT id FROM public.users WHERE id IN ($1,$2) AND (id<>$1 OR is_active)
         ORDER BY id FOR SHARE",
    )
    .bind(requester)
    .bind(editor)
    .fetch_all(db)
    .await?;
    Ok(rows.contains(&requester) && rows.contains(&editor))
}

/// Assignment and policy changes can target inactive accounts. Lock all rows
/// in a stable order and return eligibility from that same locked version.
pub(crate) async fn lock_for_update(
    db: &mut PgConnection,
    ids: &[i32],
) -> Result<Vec<(i32, bool)>, sqlx::Error> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_as("SELECT id,is_active FROM public.users WHERE id=ANY($1) ORDER BY id FOR UPDATE")
        .bind(ids)
        .fetch_all(db)
        .await
}

pub(crate) async fn lock_active_language(
    db: &mut PgConnection,
    id: i32,
) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT coalesce(language,'en') FROM public.users WHERE id=$1 AND is_active FOR SHARE",
    )
    .bind(id)
    .fetch_optional(db)
    .await
}

/// Keep the account preference and configured fallback in the caller's snapshot.
pub(crate) async fn preferred_language(
    db: &mut PgConnection,
    user: Option<i32>,
) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT coalesce((SELECT language FROM public.users WHERE id=$1),
                         (SELECT value FROM public.params WHERE name='DEFAULT_LANGUAGE'))",
    )
    .bind(user)
    .fetch_one(db)
    .await
}

#[derive(Deserialize)]
pub(crate) struct ProviderOwner {
    pub(crate) id: i32,
    pub(crate) display_name: Option<String>,
    pub(crate) email: String,
    pub(crate) is_active: bool,
}

/// Return total capacity alongside only the visible owners. A left join keeps
/// the count even for an empty selection. Existing assignments can be inactive.
pub(crate) async fn provider_owners(
    db: &mut PgConnection,
    requester: i32,
    manage: bool,
    assigned: &[i32],
) -> Result<(i64, Vec<ProviderOwner>), sqlx::Error> {
    let rows = sqlx::query_as::<_, (i64, Option<SqlJson<ProviderOwner>>)>(
        "SELECT total.n,CASE WHEN owner.id IS NOT NULL THEN row_to_json(owner) END
         FROM (SELECT count(*) AS n FROM public.users WHERE is_active) total
         LEFT JOIN (
             SELECT id,nullif(display_name,'') AS display_name,email,is_active FROM public.users
             WHERE (is_active AND ($1 OR id=$2)) OR id=ANY($3)
         ) owner ON true ORDER BY owner.display_name,owner.email",
    )
    .bind(manage)
    .bind(requester)
    .bind(assigned)
    .fetch_all(db)
    .await?;
    let count = rows.first().map_or(0, |row| row.0);
    let owners = rows
        .into_iter()
        .filter_map(|(_, owner)| owner.map(|o| o.0))
        .collect();
    Ok((count, owners))
}

#[derive(Serialize, FromRow)]
pub(crate) struct Manager {
    id: i32,
    email: String,
    display_name: Option<String>,
    is_current_user: bool,
    #[sqlx(default)]
    agent_id: Option<i32>,
}

#[derive(FromRow)]
pub(crate) struct OwnerOption {
    pub(crate) id: i32,
    pub(crate) email: String,
    pub(crate) display_name: Option<String>,
    pub(crate) avatar_url: Option<String>,
}

pub(crate) async fn active_options(
    db: &mut PgConnection,
    user: i32,
    global: bool,
) -> Result<Vec<OwnerOption>, sqlx::Error> {
    sqlx::query_as(
        "SELECT id,email,display_name,
            CASE WHEN avatar_key IS NOT NULL AND avatar_mime_type IS NOT NULL
                 THEN '/api/auth/avatars/'||avatar_key::text END AS avatar_url
         FROM public.users WHERE is_active AND ($2 OR id=$1)",
    )
    .bind(user)
    .bind(global)
    .fetch_all(db)
    .await
}

#[derive(Serialize, FromRow)]
pub(crate) struct EmailOption {
    pub(crate) id: i32,
    pub(crate) email: String,
    pub(crate) label: String,
}

pub(crate) async fn active_email_options(
    db: &mut PgConnection,
) -> Result<Vec<EmailOption>, sqlx::Error> {
    sqlx::query_as(
        "SELECT id,email,coalesce(nullif(display_name,''),email) AS label
         FROM public.users WHERE is_active ORDER BY display_name,email",
    )
    .fetch_all(db)
    .await
}

/// The global selector has a bounded public window. A personal selector
/// never enumerates other accounts, including when its owner is past that window.
pub(crate) async fn manager_options(
    db: &mut PgConnection,
    user: i32,
    global: bool,
) -> Result<Vec<Manager>, sqlx::Error> {
    sqlx::query_as(
        "SELECT id,email,display_name,id=$1 AS is_current_user FROM (
            SELECT id,email,display_name,is_active FROM public.users
            WHERE $2 OR id=$1 ORDER BY id
         ) candidates WHERE is_active ORDER BY id",
    )
    .bind(user)
    .bind(global)
    .fetch_all(db)
    .await
}

/// Protect the displayed page for a delegated manager selection.
pub(crate) async fn lock_manager_labels(
    db: &mut PgConnection,
    user: i32,
    global: bool,
    skip: i64,
    limit: i64,
) -> Result<Vec<(i32, String)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT id,coalesce(nullif(display_name,''),email)
         FROM public.users WHERE is_active AND ($1 OR id=$2)
         ORDER BY id OFFSET $3 LIMIT $4 FOR SHARE",
    )
    .bind(global)
    .bind(user)
    .bind(skip)
    .bind(limit)
    .fetch_all(db)
    .await
}

#[derive(Serialize, FromRow)]
pub(crate) struct UserOption {
    id: i32,
    email: String,
    display_name: Option<String>,
}

/// Assignment searches include invited and inactive humans. Match the literal
/// substring even if an email contains a SQL wildcard.
pub(crate) async fn assignment_options(
    db: impl PgExecutor<'_>,
    query: &str,
) -> Result<Vec<UserOption>, sqlx::Error> {
    sqlx::query_as(
        "SELECT id,email,display_name FROM public.users WHERE strpos(lower(email),lower($1))>0
         OR strpos(lower(display_name),lower($1))>0 ORDER BY email,id",
    )
    .bind(query)
    .fetch_all(db)
    .await
}

#[derive(Deserialize, Serialize, FromRow)]
pub(crate) struct Human {
    id: i32,
    label: String,
    active: bool,
    avatar_url: Option<String>,
}

pub(crate) const HUMAN_COLUMNS: &str =
    "u.id,coalesce(nullif(u.display_name,''),u.email) AS label,u.is_active AS active,
     CASE WHEN u.avatar_key IS NOT NULL AND u.avatar_mime_type IS NOT NULL
          THEN '/api/auth/avatars/'||u.avatar_key::text END AS avatar_url";

pub(crate) async fn human_options(
    db: impl PgExecutor<'_>,
    search: &str,
    active_only: bool,
    limit: i64,
) -> Result<Vec<Human>, sqlx::Error> {
    let search = (!search.trim().is_empty()).then(|| format!("%{}%", search.trim()));
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {HUMAN_COLUMNS} FROM public.users u WHERE (NOT $1 OR u.is_active)
         AND ($2::text IS NULL OR u.email ILIKE $2 OR u.display_name ILIKE $2) ORDER BY u.id LIMIT $3"
    )))
    .bind(active_only)
    .bind(search)
    .bind(limit)
    .fetch_all(db)
    .await
}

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
