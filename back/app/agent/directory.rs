//! Bounded projection of the shared agent directory.

pub(crate) mod management;
pub(crate) mod profile;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sqlx::{FromRow, PgConnection, Postgres, Transaction};

use crate::app::harness::contracts::InferenceError;

const MAX_PAGE_CHARS: usize = 4000;
// Match Python's str.strip(), including the four additional separators it treats as whitespace.
const WHITESPACE: &str = "\t\n\u{b}\u{c}\r\u{1c}\u{1d}\u{1e}\u{1f} \u{85}\u{a0}\u{1680}\u{2000}\u{2001}\u{2002}\u{2003}\u{2004}\u{2005}\u{2006}\u{2007}\u{2008}\u{2009}\u{200a}\u{2028}\u{2029}\u{202f}\u{205f}\u{3000}";
const MATCHING_MEMBERSHIP: &str = "SELECT FROM public.agent_teams membership
         JOIN public.agent_groups team ON team.id = membership.team_id AND team.deleted_at IS NULL
         WHERE membership.agent_id = agent.id
           AND ($1::bigint IS NULL OR membership.team_id = $1)
           AND ($2::text IS NULL OR lower(team.name) = $2)";

/// Document Data reports use only matching live traces in the manager's scope.
pub(crate) async fn data_usages(
    db: &mut PgConnection,
    uris: &[String],
    user: i32,
    global: bool,
    size: i64,
    offset: i64,
) -> Result<(i64, Value), sqlx::Error> {
    sqlx::query_as(include_str!("directory/data_usages.sql"))
        .bind(uris)
        .bind(user)
        .bind(global)
        .bind(size)
        .bind(offset)
        .fetch_one(db)
        .await
}

pub(crate) fn schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "properties": {
            "limit": {"type": "integer", "minimum": 1, "maximum": 500, "default": 50},
            "offset": {"type": "integer", "minimum": 0, "default": 0},
            "team_id": {"anyOf": [{"type": "integer", "exclusiveMinimum": 0}, {"type": "null"}], "default": null},
            "team_name": {"anyOf": [{"type": "string", "minLength": 1, "maxLength": 255}, {"type": "null"}], "default": null}
        }
    })
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct AgentList {
    limit: i64,
    offset: i64,
    team_id: Option<i64>,
    team_name: Option<String>,
}

impl Default for AgentList {
    fn default() -> Self {
        Self {
            limit: 50,
            offset: 0,
            team_id: None,
            team_name: None,
        }
    }
}

impl AgentList {
    pub(crate) fn validate(&self) -> Result<(), InferenceError> {
        if !(1..=500).contains(&self.limit)
            || self.offset < 0
            || self.team_id.is_some_and(|id| id < 1)
            || self.team_name.as_deref().is_some_and(|name| {
                name.trim_matches(is_whitespace).is_empty() || name.chars().count() > 255
            })
        {
            return Err(InferenceError::InvalidRequest(
                "Invalid agent_list arguments.",
            ));
        }
        Ok(())
    }

    fn team_name_key(&self) -> Option<String> {
        self.team_name
            .as_deref()
            .map(|name| name.trim_matches(is_whitespace).to_lowercase())
    }
}

fn is_whitespace(character: char) -> bool {
    WHITESPACE.contains(character)
}

#[derive(FromRow)]
struct AgentRow {
    id: i32,
    code: String,
    name: String,
    job_title: String,
    has_avatar: bool,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct AgentEntry {
    id: i32,
    agent_id: i32,
    resource_uri: String,
    code: String,
    name: String,
    job_title: String,
    avatar_uri: Option<String>,
}

impl From<AgentRow> for AgentEntry {
    fn from(row: AgentRow) -> Self {
        Self {
            id: row.id,
            agent_id: row.id,
            resource_uri: format!("galaris://agent/{}", row.id),
            code: preview(&row.code, 100),
            name: preview(&row.name, 200),
            job_title: preview(&row.job_title, 100),
            avatar_uri: row
                .has_avatar
                .then(|| format!("galaris://agent/{}/avatar", row.id)),
        }
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct AgentPage {
    items: Vec<AgentEntry>,
    count: usize,
    offset: i64,
    limit: i64,
    has_more: bool,
    next_offset: Option<i64>,
}

/// Project the directory under the caller's current Agent Service authorization.
pub(crate) async fn list(
    db: &mut Transaction<'_, Postgres>,
    arguments: AgentList,
) -> Result<String, InferenceError> {
    arguments.validate()?;
    let rows = sqlx::query_as::<_, AgentRow>(&format!(
        r#"SELECT agent.id, left(agent.code, 101) AS code,
                  left(btrim(agent.first_name || ' ' || agent.last_name, $5), 201) AS name,
                  coalesce(left(agent.job_title, 101), '') AS job_title, agent.avatar IS NOT NULL AS has_avatar
           FROM public.agents agent
           WHERE agent.deleted_at IS NULL
             AND (($1::bigint IS NULL AND $2::text IS NULL) OR EXISTS ({MATCHING_MEMBERSHIP}))
           ORDER BY lower(agent.first_name) COLLATE "und-x-icu",
                    lower(agent.last_name) COLLATE "und-x-icu", agent.id
           OFFSET $3 LIMIT $4"#,
    ))
    .bind(arguments.team_id)
    .bind(arguments.team_name_key())
    .bind(arguments.offset)
    .bind(arguments.limit + 1)
    .bind(WHITESPACE)
    .fetch_all(&mut **db)
    .await
    .map_err(|_| InferenceError::Storage)?;
    render_page(rows, &arguments)
}

fn preview(value: &str, limit: usize) -> String {
    let single_line = value.replace('\n', " ");
    if single_line.chars().count() <= limit {
        return single_line;
    }
    let end = single_line
        .char_indices()
        .nth(limit - 3)
        .map_or(single_line.len(), |(end, _)| end);
    format!("{}...", single_line[..end].trim_end_matches(is_whitespace))
}

fn render_page(rows: Vec<AgentRow>, arguments: &AgentList) -> Result<String, InferenceError> {
    let available = rows.len();
    let mut page = AgentPage {
        items: Vec::new(),
        count: 0,
        offset: arguments.offset,
        limit: arguments.limit,
        has_more: false,
        next_offset: None,
    };
    let mut result = serde_json::to_string(&page).map_err(|_| InferenceError::Storage)?;
    for row in rows.into_iter().take(arguments.limit as usize) {
        page.items.push(row.into());
        page.count = page.items.len();
        page.has_more = available > page.count;
        page.next_offset = page.has_more.then(|| page.offset + page.count as i64);
        let candidate = serde_json::to_string(&page).map_err(|_| InferenceError::Storage)?;
        if candidate.chars().count() > MAX_PAGE_CHARS {
            break;
        }
        result = candidate;
    }
    Ok(result)
}

/// Recheck the identities and requested team scope of an authenticated prior receipt.
pub(crate) async fn receipt_visible(
    db: &mut Transaction<'_, Postgres>,
    args: &Map<String, Value>,
    content: &str,
) -> Result<bool, InferenceError> {
    if content.len() > MAX_PAGE_CHARS * 4 || content.chars().count() > MAX_PAGE_CHARS {
        return Ok(false);
    }
    let (Ok(arguments), Ok(page)) = (
        AgentList::deserialize(Value::Object(args.clone())),
        serde_json::from_str::<AgentPage>(content),
    ) else {
        return Ok(false);
    };
    if arguments.validate().is_err()
        || page.offset != arguments.offset
        || page.limit != arguments.limit
        || page.count != page.items.len()
        || page.count > arguments.limit as usize
        || !valid_cursor(&page)
        || page.items.iter().any(|entry| {
            entry.id <= 0
                || entry.agent_id != entry.id
                || entry.resource_uri != format!("galaris://agent/{}", entry.id)
                || entry
                    .avatar_uri
                    .as_ref()
                    .is_some_and(|uri| uri != &format!("galaris://agent/{}/avatar", entry.id))
                || entry.code.chars().count() > 100
                || entry.name.chars().count() > 200
                || entry.job_title.chars().count() > 100
        })
    {
        return Ok(false);
    }
    if page.items.is_empty() {
        return Ok(true);
    }
    let ids = page
        .items
        .into_iter()
        .map(|entry| entry.id)
        .collect::<Vec<_>>();
    let visible = sqlx::query_scalar::<_, i32>(&format!(
        "SELECT agent.id FROM public.agents agent
         WHERE agent.deleted_at IS NULL AND agent.id = ANY($3)
           AND (($1::bigint IS NULL AND $2::text IS NULL)
                OR EXISTS ({MATCHING_MEMBERSHIP} FOR SHARE OF membership, team))
         ORDER BY agent.id FOR SHARE OF agent",
    ))
    .bind(arguments.team_id)
    .bind(arguments.team_name_key())
    .bind(&ids)
    .fetch_all(&mut **db)
    .await
    .map_err(|_| InferenceError::Storage)?;
    Ok(visible.len() == ids.len())
}

fn valid_cursor(page: &AgentPage) -> bool {
    if page.has_more {
        page.count > 0
            && page.next_offset.is_some()
            && page.next_offset == page.offset.checked_add(page.count as i64)
    } else {
        page.next_offset.is_none()
    }
}

/// The caller plus non-deleted agents sharing an active team. Resolve this on
/// each delegated operation, never from a previous list or a cached identity.
pub(crate) async fn active_team_agent_ids(
    db: &mut PgConnection,
    caller: i32,
) -> Result<Vec<i32>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT agent.id FROM public.agents agent WHERE agent.deleted_at IS NULL AND (
            agent.id=$1 OR agent.id IN (
                SELECT peer_id FROM public.agent_team_peers WHERE agent_id=$1
            )
         ) ORDER BY agent.id",
    )
    .bind(caller)
    .fetch_all(db)
    .await
}

#[cfg(test)]
mod tests;
