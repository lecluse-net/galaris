//! Read-only Team catalogue and human membership projections.

use std::collections::BTreeMap;

use galaris_database::{Error, PgConnection, PgRow, Row, query, query_scalar};
use serde::Serialize;

pub mod write;

pub const TEAM_ACCESS: &[&str] = &["TEAM_ACCESS"];
pub const DIRECTORY_ACCESS: &[&str] = &[
    "TEAM_ACCESS",
    "READ_USER",
    "CREATE_USER",
    "UPDATE_USER",
    "DELETE_USER",
];

const HUMAN_FIELDS: &str = "
    human.id,
    coalesce(nullif(human.display_name, ''), human.email) AS label,
    human.is_active AS active,
    CASE WHEN human.avatar_mime_type IS NOT NULL
         THEN '/api/auth/avatars/' || human.avatar_key::text END AS avatar_url";

#[derive(Serialize)]
pub struct HumanInfo {
    id: i32,
    label: String,
    active: bool,
    avatar_url: Option<String>,
}

impl HumanInfo {
    fn from_row(row: &PgRow) -> Result<Self, Error> {
        Ok(Self {
            id: row.try_get("id")?,
            label: row.try_get("label")?,
            active: row.try_get("active")?,
            avatar_url: row.try_get("avatar_url")?,
        })
    }
}

#[derive(Serialize)]
pub struct TeamInfo {
    id: i32,
    name: String,
    description: String,
    order: i32,
    manager_user_id: Option<i32>,
    human_count: i64,
    human_members: Vec<HumanInfo>,
    manager: Option<HumanInfo>,
}

/// Read the live directory, optionally filtered by human membership. Scope
/// and all previews are read on the caller's single authorization snapshot.
pub async fn list(
    connection: &mut PgConnection,
    member: Option<i64>,
) -> Result<Vec<TeamInfo>, Error> {
    summaries(connection, member, None).await
}

async fn summaries(
    connection: &mut PgConnection,
    member: Option<i64>,
    team_id: Option<i32>,
) -> Result<Vec<TeamInfo>, Error> {
    let rows = query(&format!(
        "SELECT team.id AS team_id, team.name, team.description, team.\"order\",
                team.manager_user_id, counts.human_count, {HUMAN_FIELDS}
           FROM public.agent_groups AS team
           LEFT JOIN public.users AS human ON human.id = team.manager_user_id
           CROSS JOIN LATERAL (
               SELECT count(*) AS human_count FROM public.team_users AS membership
               JOIN public.users AS member ON member.id = membership.user_id
               WHERE membership.team_id = team.id
           ) AS counts
          WHERE team.deleted_at IS NULL
            AND ($2::integer IS NULL OR team.id = $2)
            AND ($1::bigint IS NULL OR EXISTS (
                SELECT FROM public.team_users AS membership
                WHERE membership.team_id = team.id AND membership.user_id = $1))
          ORDER BY team.\"order\", team.name, team.id"
    ))
    .bind(member)
    .bind(team_id)
    .fetch_all(&mut *connection)
    .await?;
    let mut small = Vec::new();
    let mut teams = Vec::with_capacity(rows.len());
    for row in rows {
        let id = row.try_get("team_id")?;
        let human_count = row.try_get("human_count")?;
        if (1..=3).contains(&human_count) {
            small.push(id);
        }
        teams.push(TeamInfo {
            id,
            name: row.try_get("name")?,
            description: row.try_get("description")?,
            order: row.try_get("order")?,
            manager_user_id: row.try_get("manager_user_id")?,
            human_count,
            human_members: Vec::new(),
            manager: row
                .try_get::<Option<i32>, _>("id")?
                .map(|_| HumanInfo::from_row(&row))
                .transpose()?,
        });
    }
    if !small.is_empty() {
        let mut previews = BTreeMap::<i32, Vec<HumanInfo>>::new();
        let rows = query(&format!(
            "SELECT membership.team_id, {HUMAN_FIELDS}
               FROM public.team_users AS membership
               JOIN public.users AS human ON human.id = membership.user_id
              WHERE membership.team_id = ANY($1::integer[])
              ORDER BY human.id"
        ))
        .bind(small)
        .fetch_all(connection)
        .await?;
        for row in rows {
            previews
                .entry(row.try_get("team_id")?)
                .or_default()
                .push(HumanInfo::from_row(&row)?);
        }
        for team in &mut teams {
            team.human_members = previews.remove(&team.id).unwrap_or_default();
        }
    }
    Ok(teams)
}

/// Preserve the directory search against both display name and email,
/// including empty names, inactive humans and existing SQL LIKE wildcards.
pub async fn search_humans(
    connection: &mut PgConnection,
    search: &str,
    limit: i64,
    active_only: bool,
) -> Result<Vec<HumanInfo>, Error> {
    let term = search.trim_matches(|c: char| c.is_whitespace() || matches!(c, '\u{1c}'..='\u{1f}'));
    let pattern = (!term.is_empty()).then(|| format!("%{term}%"));
    let rows = query(&format!(
        "SELECT {HUMAN_FIELDS} FROM public.users AS human
          WHERE (NOT $1 OR human.is_active)
            AND ($2::text IS NULL OR human.display_name ILIKE $2 OR human.email ILIKE $2)
          ORDER BY human.id LIMIT $3"
    ))
    .bind(active_only)
    .bind(pattern)
    .bind(limit)
    .fetch_all(connection)
    .await?;
    rows.iter().map(HumanInfo::from_row).collect()
}

#[derive(Serialize)]
struct SelectionTeam {
    id: i32,
    name: String,
    order: i32,
}

#[derive(Serialize)]
pub struct HumanSelection {
    id: i32,
    teams: Vec<SelectionTeam>,
}

/// A selection discloses only IDs and live memberships of active humans.
/// A scoped selection still contains the requesting human without memberships.
pub async fn human_selection(
    connection: &mut PgConnection,
    only_user: Option<i32>,
) -> Result<Vec<HumanSelection>, Error> {
    let rows = query(
        "SELECT human.id AS user_id, team.id AS team_id, team.name, team.\"order\"
           FROM public.users AS human
           LEFT JOIN (public.team_users AS membership
                      JOIN public.agent_groups AS team
                        ON team.id = membership.team_id AND team.deleted_at IS NULL)
                  ON membership.user_id = human.id
          WHERE human.is_active AND ($1::integer IS NULL OR human.id = $1)
          ORDER BY human.id, team.\"order\", team.id",
    )
    .bind(only_user)
    .fetch_all(connection)
    .await?;
    let mut selection = Vec::<HumanSelection>::new();
    for row in rows {
        let id = row.try_get("user_id")?;
        if selection.last().is_none_or(|human| human.id != id) {
            selection.push(HumanSelection {
                id,
                teams: Vec::new(),
            });
        }
        if let Some(team_id) = row.try_get("team_id")?
            && let Some(human) = selection.last_mut()
        {
            human.teams.push(SelectionTeam {
                id: team_id,
                name: row.try_get("name")?,
                order: row.try_get("order")?,
            });
        }
    }
    Ok(selection)
}

/// Distinguish an empty team from a missing or soft-deleted team without a row lock.
pub async fn team_humans(
    connection: &mut PgConnection,
    team_id: i64,
) -> Result<Option<Vec<HumanInfo>>, Error> {
    let active: bool = query_scalar(
        "SELECT EXISTS(SELECT FROM public.agent_groups WHERE id = $1::bigint AND deleted_at IS NULL)",
    )
    .bind(team_id)
    .fetch_one(&mut *connection)
    .await?;
    if !active {
        return Ok(None);
    }
    let rows = query(&format!(
        "SELECT {HUMAN_FIELDS} FROM public.team_users AS membership
          JOIN public.users AS human ON human.id = membership.user_id
          WHERE membership.team_id = $1::bigint ORDER BY human.id"
    ))
    .bind(team_id)
    .fetch_all(connection)
    .await?;
    Ok(Some(
        rows.iter()
            .map(HumanInfo::from_row)
            .collect::<Result<_, _>>()?,
    ))
}
