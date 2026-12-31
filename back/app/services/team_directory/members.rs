//! Bounded projection of the active members of one shared team.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{FromRow, Postgres, Transaction};

use crate::app::inference::contracts::InferenceError;

use super::{DirectoryReadOutcome, preview};

pub(crate) fn input_schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["team_id"],
        "properties": {
            "team_id": {"type": "integer", "minimum": 1},
            "kind": {"anyOf": [{"enum": ["agent", "user"], "type": "string"}, {"type": "null"}], "default": null},
            "search": {"type": "string", "default": ""},
            "offset": {"type": "integer", "minimum": 0, "default": 0},
            "limit": {"type": "integer", "minimum": 1, "default": 50}
        }
    })
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum Kind {
    Agent,
    User,
}

impl Kind {
    fn code(self) -> &'static str {
        match self {
            Self::Agent => "agent",
            Self::User => "user",
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TeamMembers {
    team_id: i64,
    kind: Option<Kind>,
    #[serde(default)]
    search: String,
    #[serde(default)]
    offset: i64,
    #[serde(default = "default_limit")]
    limit: i64,
}

fn default_limit() -> i64 {
    50
}

impl TeamMembers {
    pub(crate) fn validate(&self) -> Result<(), InferenceError> {
        if self.team_id < 1
            || self.offset < 0
            || self.limit < 1
        {
            return Err(InferenceError::InvalidRequest(
                "Invalid team_members arguments.",
            ));
        }
        Ok(())
    }
}

#[derive(FromRow)]
struct MemberRow {
    team_name: String,
    id: Option<i32>,
    name: Option<String>,
    kind: Option<String>,
    code: Option<String>,
    job_title: Option<String>,
}

#[derive(Serialize)]
struct TeamIdentity {
    id: i32,
    agent_id: Option<i32>,
    name: String,
}

#[derive(Serialize)]
struct Member {
    kind: Kind,
    id: i32,
    agent_id: Option<i32>,
    name: String,
    code: Option<String>,
    job_title: Option<String>,
    resource_uri: Option<String>,
}

#[derive(Serialize)]
struct MembersPage {
    items: Vec<Member>,
    count: usize,
    offset: i64,
    limit: i64,
    has_more: bool,
    next_offset: Option<i64>,
    team: TeamIdentity,
}

/// Read under the caller's current Service authorization. The requested team
/// and its page are projected in one statement, including an empty live team.
pub(crate) async fn list(
    db: &mut Transaction<'_, Postgres>,
    arguments: TeamMembers,
) -> Result<DirectoryReadOutcome, InferenceError> {
    arguments.validate()?;
    let Ok(team_id) = i32::try_from(arguments.team_id) else {
        return Ok(DirectoryReadOutcome::TeamNotFound);
    };
    let rows = sqlx::query_as::<_, MemberRow>(
        "SELECT team.name AS team_name, page.id, page.name, page.kind, page.code, page.job_title
         FROM public.agent_groups team
         LEFT JOIN LATERAL (
             SELECT member.*
             FROM (
                 SELECT 'user'::text AS kind, account.id,
                        COALESCE(NULLIF(trim(account.display_name), ''), 'User ' || account.id::text) AS name,
                        NULL::text AS code, NULL::text AS job_title
                 FROM public.team_users membership
                 JOIN public.users account ON account.id = membership.user_id AND account.is_active
                 WHERE membership.team_id = team.id
                 UNION ALL
                 SELECT 'agent'::text AS kind, agent.id,
                        COALESCE(NULLIF(trim(agent.first_name || ' ' || agent.last_name), ''), agent.code) AS name,
                        NULLIF(agent.code, ''), NULLIF(agent.job_title, '')
                 FROM public.agent_teams membership
                 JOIN public.agents agent ON agent.id = membership.agent_id AND agent.deleted_at IS NULL
                 WHERE membership.team_id = team.id
             ) member
             WHERE ($2::text IS NULL OR member.kind = $2) AND strpos(lower(member.name), $3) > 0
             ORDER BY lower(member.name), member.kind, member.id OFFSET $4 LIMIT $5
         ) page ON true
         WHERE team.id = $1 AND team.deleted_at IS NULL
         ORDER BY lower(page.name), page.kind, page.id",
    )
    .bind(team_id)
    .bind(arguments.kind.map(Kind::code))
    .bind(arguments.search.trim().to_lowercase())
    .bind(arguments.offset)
    .bind(arguments.limit.saturating_add(1))
    .fetch_all(&mut **db)
    .await
    .map_err(|_| InferenceError::Storage)?;
    let Some(found) = rows.first() else {
        return Ok(DirectoryReadOutcome::TeamNotFound);
    };
    let team = TeamIdentity {
        id: team_id,
        agent_id: None,
        name: preview(&found.team_name),
    };
    let members = rows
        .into_iter()
        .filter_map(|row| row.id.map(|id| (row, id)))
        .map(|(row, id)| {
            let kind = match row.kind.as_deref() {
                Some("agent") => Kind::Agent,
                Some("user") => Kind::User,
                _ => return Err(InferenceError::Storage),
            };
            let agent = matches!(kind, Kind::Agent);
            Ok(Member {
                kind,
                id,
                agent_id: agent.then_some(id),
                name: preview(row.name.as_deref().ok_or(InferenceError::Storage)?),
                code: row.code.as_deref().map(preview),
                job_title: row.job_title.as_deref().map(preview),
                resource_uri: agent.then(|| format!("galaris://agent/{id}")),
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    render_page(team, members, arguments.offset, arguments.limit).map(DirectoryReadOutcome::Page)
}

fn render_page(
    team: TeamIdentity,
    members: Vec<Member>,
    offset: i64,
    limit: i64,
) -> Result<String, InferenceError> {
    let available = members.len();
    let items = members.into_iter().take(limit as usize).collect::<Vec<_>>();
    let count = items.len();
    let has_more = available > count;
    serde_json::to_string(&MembersPage {
        items,
        count,
        offset,
        limit,
        has_more,
        team,
        next_offset: has_more.then(|| offset.saturating_add(count as i64)),
    })
    .map_err(|_| InferenceError::Storage)
}

#[cfg(test)]
#[path = "../tests/team_directory/members/mod.rs"]
mod tests;
