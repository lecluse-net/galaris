//! Read-only projection for User administration, including pending invitations.

use galaris_database::{Error, PgConnection, Row, query, query_scalar};
use serde::Serialize;

use crate::profile::{PUBLIC_FIELDS, UserProfile};

#[derive(Default)]
pub enum Sort {
    #[default]
    Id,
    Email,
    DisplayName,
    Active,
    Created,
}

impl Sort {
    fn column(&self) -> &'static str {
        match self {
            Self::Id => "account.id",
            Self::Email => "account.email",
            Self::DisplayName => "account.display_name",
            Self::Active => "account.is_active",
            Self::Created => "account.created_at",
        }
    }
}

pub struct Page {
    pub skip: i64,
    pub limit: i64,
    pub search: Option<String>,
    pub sort: Sort,
    pub descending: bool,
    pub role_id: Option<i64>,
    pub team_id: Option<i64>,
    pub active: Option<bool>,
}

#[derive(Serialize)]
pub struct Entry {
    #[serde(flatten)]
    profile: UserProfile,
    #[serde(skip_serializing_if = "Option::is_none")]
    assignments: Option<Vec<AssignedRole>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    teams: Option<Vec<MemberTeam>>,
}

#[derive(Serialize)]
struct AssignedRole {
    id: i32,
    code: String,
    display_name: Option<String>,
}

#[derive(Serialize)]
struct MemberTeam {
    id: i32,
    name: String,
}

#[derive(Serialize)]
pub struct PublicIdentity {
    pub id: i32,
    email: String,
    display_name: Option<String>,
}

/// Literal, case-insensitive search for the Assignment editor. Retains the
/// historical ability to find an inactive or invited identity.
pub async fn assignment_options(
    db: &mut PgConnection, search: &str,
) -> Result<Vec<PublicIdentity>, Error> {
    let mut pattern = String::from("%");
    for character in search.chars() {
        if matches!(character, '%' | '_' | '/') { pattern.push('/'); }
        pattern.push(character);
    }
    pattern.push('%');
    query("SELECT id, email, display_name FROM public.users
        WHERE email ILIKE $1 ESCAPE '/' OR display_name ILIKE $1 ESCAPE '/'
        ORDER BY email, id LIMIT 50").bind(pattern).fetch_all(db).await?
        .into_iter().map(|row| Ok(PublicIdentity {
            id: row.try_get("id")?, email: row.try_get("email")?, display_name: row.try_get("display_name")?,
        })).collect()
}

/// Return active identities in the ordered first page, or just the active
/// account requested by the caller. Never select credentials or role data.
pub async fn active_public_identities(
    connection: &mut PgConnection,
    account: Option<i32>,
    limit: i64,
) -> Result<Vec<PublicIdentity>, Error> {
    query("SELECT id, email, display_name FROM (
           SELECT id, email, display_name, is_active FROM public.users
           WHERE ($1::integer IS NULL OR id = $1) ORDER BY id LIMIT $2
           ) AS page WHERE is_active ORDER BY id")
        .bind(account)
        .bind(limit)
        .fetch_all(connection)
        .await?
        .into_iter()
        .map(|row| Ok(PublicIdentity {
            id: row.try_get("id")?,
            email: row.try_get("email")?,
            display_name: row.try_get("display_name")?,
        }))
        .collect()
}

// Reuse the exact filters in count and page queries; the caller owns the
// repeatable-read transaction so they also see the same authorization snapshot.
const FILTERS: &str = "FROM public.users AS account
 WHERE ($1::text IS NULL OR account.email ILIKE $1 OR account.display_name ILIKE $1)
   AND ($2::bigint IS NULL OR EXISTS (
       SELECT 1 FROM public.assignments AS assignment
       WHERE assignment.user_id = account.id AND assignment.role_id = $2 AND assignment.deleted_at IS NULL
   ))
   AND ($3::bigint IS NULL OR EXISTS (
       SELECT 1 FROM public.team_users AS membership
       JOIN public.agent_groups AS team ON team.id = membership.team_id
       WHERE membership.user_id = account.id AND team.id = $3 AND team.deleted_at IS NULL
   ))
   AND ($4::boolean IS NULL OR account.is_active = $4)";

pub async fn list(
    connection: &mut PgConnection,
    page: Page,
    include_roles: bool,
    include_teams: bool,
) -> Result<(i64, Vec<Entry>), Error> {
    let pattern = page
        .search
        .filter(|search| !search.is_empty())
        .map(|search| format!("%{search}%"));
    let count = query_scalar(&format!("SELECT count(account.id) {FILTERS}"))
        .bind(pattern.as_deref())
        .bind(page.role_id)
        .bind(page.team_id)
        .bind(page.active)
        .fetch_one(&mut *connection)
        .await?;
    let direction = if page.descending { "DESC" } else { "ASC" };
    let statement = format!(
        "SELECT {PUBLIC_FIELDS} {FILTERS} ORDER BY {} {direction}, account.id ASC OFFSET $5 LIMIT $6",
        page.sort.column()
    );
    let rows = query(&statement)
        .bind(pattern.as_deref())
        .bind(page.role_id)
        .bind(page.team_id)
        .bind(page.active)
        .bind(page.skip)
        .bind(page.limit)
        .fetch_all(&mut *connection)
        .await?;
    let mut entries = rows
        .into_iter()
        .map(|row| {
            Ok(Entry {
                profile: UserProfile::from_row(row)?,
                assignments: include_roles.then(Vec::new),
                teams: include_teams.then(Vec::new),
            })
        })
        .collect::<Result<Vec<_>, Error>>()?;
    if entries.is_empty() || !(include_roles || include_teams) {
        return Ok((count, entries));
    }
    let ids: Vec<_> = entries.iter().map(|entry| entry.profile.id).collect();
    let index: std::collections::BTreeMap<_, _> = ids
        .iter()
        .enumerate()
        .map(|(index, id)| (*id, index))
        .collect();
    if include_roles {
        let rows = query("SELECT assignment.user_id, role.id, role.code, role.display_name
            FROM public.assignments AS assignment JOIN public.roles AS role ON role.id = assignment.role_id
            WHERE assignment.user_id = ANY($1) AND assignment.deleted_at IS NULL
            ORDER BY role.code, role.id")
            .bind(&ids).fetch_all(&mut *connection).await?;
        for row in rows {
            let id: i32 = row.try_get("user_id")?;
            if let Some(roles) = index
                .get(&id)
                .and_then(|&position| entries[position].assignments.as_mut())
            {
                roles.push(AssignedRole {
                    id: row.try_get("id")?,
                    code: row.try_get("code")?,
                    display_name: row.try_get("display_name")?,
                });
            }
        }
    }
    if include_teams {
        let rows = query("SELECT membership.user_id, team.id, team.name
            FROM public.team_users AS membership JOIN public.agent_groups AS team ON team.id = membership.team_id
            WHERE membership.user_id = ANY($1) AND team.deleted_at IS NULL
            ORDER BY team.\"order\", team.id")
            .bind(&ids).fetch_all(connection).await?;
        for row in rows {
            let id: i32 = row.try_get("user_id")?;
            if let Some(teams) = index
                .get(&id)
                .and_then(|&position| entries[position].teams.as_mut())
            {
                teams.push(MemberTeam {
                    id: row.try_get("id")?,
                    name: row.try_get("name")?,
                });
            }
        }
    }
    Ok((count, entries))
}

/// Unlike /me, the existing administrative read also returns inactive and invited accounts.
pub async fn detail(
    connection: &mut PgConnection,
    user_id: i32,
) -> Result<Option<UserProfile>, Error> {
    let statement = format!("SELECT {PUBLIC_FIELDS} FROM public.users WHERE id = $1");
    query(&statement)
        .bind(user_id)
        .fetch_optional(connection)
        .await?
        .map(UserProfile::from_row)
        .transpose()
}

/// Batch the public profiles for an already authorized Assignment page.
pub async fn profiles_for_assignments(
    db: &mut PgConnection, ids: &[i32],
) -> Result<std::collections::BTreeMap<i32, UserProfile>, Error> {
    let statement = format!("SELECT {PUBLIC_FIELDS} FROM public.users WHERE id=ANY($1)");
    query(&statement).bind(ids).fetch_all(db).await?.into_iter()
        .map(|row| UserProfile::from_row(row).map(|profile| (profile.id, profile))).collect()
}
