//! The Agent Service's shared team directory MCP read.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{FromRow, Postgres, Transaction};

use crate::app::agent::{contracts::InferenceError, directory as agent_directory};

pub(crate) mod approval;
pub(crate) mod members;

pub(crate) const NAME: &str = "team_list";
pub(crate) const WIRE_NAME: &str = "mcp__galaris__team_list";
pub(crate) const DESCRIPTION: &str = "Discover shared teams, including empty teams, with IDs, name and description previews, and counts of active humans and non-deleted agents. Search matches a literal case-insensitive substring. Follow next_offset until null, preserving the search.";
const MAX_PAGE_CHARS: usize = 4_000;
pub(crate) const TEAM_NOT_FOUND_MESSAGE: &str =
    "Team not found; refresh team_list and select a current team ID";

#[derive(Debug, Eq, PartialEq)]
pub(crate) enum DirectoryReadOutcome {
    Page(String),
    TeamNotFound,
}

impl DirectoryReadOutcome {
    pub(crate) fn content(&self) -> &str {
        match self {
            Self::Page(content) => content,
            Self::TeamNotFound => TEAM_NOT_FOUND_MESSAGE,
        }
    }

    pub(crate) fn succeeded(&self) -> bool {
        matches!(self, Self::Page(_))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum DirectoryRead {
    List,
    Members,
    Agents,
}

impl DirectoryRead {
    const ALL: [Self; 3] = [Self::List, Self::Members, Self::Agents];
    pub(crate) const APPROVAL_TOOLS: [Self; 2] = [Self::List, Self::Members];

    pub(crate) fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|read| read.name() == name)
    }

    pub(crate) fn from_wire_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|read| read.wire_name() == name)
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::List => NAME,
            Self::Members => "team_members",
            Self::Agents => "agent_list",
        }
    }

    pub(crate) fn wire_name(self) -> &'static str {
        match self {
            Self::List => WIRE_NAME,
            Self::Members => "mcp__galaris__team_members",
            Self::Agents => "mcp__galaris__agent_list",
        }
    }

    pub(crate) fn description(self) -> &'static str {
        match self {
            Self::List => DESCRIPTION,
            Self::Members => {
                "List one active team's users and non-deleted agents by team_id. The pair (kind, id) identifies a member. Filter by kind or a literal case-insensitive name substring. Follow next_offset until null, preserving the team and filters. Human account details are excluded and discovery grants no contact or management rights."
            }
            Self::Agents => {
                "List Galaris agents in compact JSON pages with ID, profile URI, photo avatar_uri (null if absent), code, name and job title. Optionally filter by team_id or exact team_name (case-insensitive); both filters intersect. Follow next_offset until null, preserving the same team filters. A page may contain fewer than limit entries to stay bounded."
            }
        }
    }

    pub(crate) fn schema(self) -> Value {
        match self {
            Self::List => input_schema(),
            Self::Members => members::input_schema(),
            Self::Agents => agent_directory::schema(),
        }
    }

    pub(crate) fn valid_arguments(self, value: &Value) -> bool {
        if !value.is_object() {
            return false;
        }
        match self {
            Self::List => serde_json::from_value::<TeamList>(value.clone())
                .is_ok_and(|input| input.validate().is_ok()),
            Self::Members => serde_json::from_value::<members::TeamMembers>(value.clone())
                .is_ok_and(|input| input.validate().is_ok()),
            Self::Agents => serde_json::from_value::<agent_directory::AgentList>(value.clone())
                .is_ok_and(|input| input.validate().is_ok()),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct DirectoryReads {
    list: bool,
    members: bool,
    agents: bool,
}

impl DirectoryReads {
    pub(crate) const NONE: Self = Self {
        list: false,
        members: false,
        agents: false,
    };
    pub(crate) const LIST: Self = Self {
        list: true,
        members: false,
        agents: false,
    };

    pub(crate) const MEMBERS: Self = Self {
        list: false,
        members: true,
        agents: false,
    };

    pub(crate) fn contains(self, read: DirectoryRead) -> bool {
        match read {
            DirectoryRead::List => self.list,
            DirectoryRead::Members => self.members,
            DirectoryRead::Agents => self.agents,
        }
    }

    pub(crate) fn insert(&mut self, read: DirectoryRead) -> bool {
        let included = match read {
            DirectoryRead::List => &mut self.list,
            DirectoryRead::Members => &mut self.members,
            DirectoryRead::Agents => &mut self.agents,
        };
        !std::mem::replace(included, true)
    }

    pub(crate) fn iter(self) -> impl Iterator<Item = DirectoryRead> {
        DirectoryRead::ALL
            .into_iter()
            .filter(move |read| self.contains(*read))
    }
}

pub(crate) fn input_schema() -> Value {
    json!({
        "type": "object", "additionalProperties": false,
        "properties": {
            "search": {"type": "string", "maxLength": 200, "default": ""},
            "offset": {"type": "integer", "minimum": 0, "default": 0},
            "limit": {"type": "integer", "minimum": 1, "maximum": 500, "default": 50},
        }
    })
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct TeamList {
    search: String,
    offset: i64,
    limit: i64,
}

impl Default for TeamList {
    fn default() -> Self {
        Self {
            search: String::new(),
            offset: 0,
            limit: 50,
        }
    }
}

impl TeamList {
    pub(crate) fn validate(&self) -> Result<(), InferenceError> {
        if self.search.chars().count() > 200 || self.offset < 0 || !(1..=500).contains(&self.limit)
        {
            return Err(InferenceError::InvalidRequest("Invalid team_list page."));
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Binding {
    service_id: i32,
    connection_id: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PolicyScope {
    pub(crate) service_id: i32,
    pub(crate) connection_id: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PolicyMode {
    Enabled,
    Ask,
    Disabled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PolicySource {
    Connection,
    Tool,
    Software,
}

/// Read the live effective policy of the exact Agent Service account.
/// This scope identifies a policy row and cannot execute the directory read.
pub(crate) async fn lock_policy(
    db: &mut Transaction<'_, Postgres>,
    agent_id: i32,
) -> Result<(PolicyScope, PolicyMode, PolicySource), InferenceError> {
    lock_policy_for(db, agent_id, DirectoryRead::List).await
}

pub(crate) async fn lock_policy_for(
    db: &mut Transaction<'_, Postgres>,
    agent_id: i32,
    read: DirectoryRead,
) -> Result<(PolicyScope, PolicyMode, PolicySource), InferenceError> {
    // The configuration writers lock the parent Service before changing a
    // connection or a function override. Read overrides after taking that lock,
    // including when either override row did not yet exist.
    let service_id = sqlx::query_scalar::<_, i32>(
        "SELECT id FROM public.services WHERE code = 'agent' FOR SHARE",
    )
    .fetch_optional(&mut **db)
    .await
    .map_err(|_| InferenceError::Storage)?
    .ok_or(InferenceError::Forbidden)?;
    let rows = sqlx::query_as::<_, (i32, Option<String>, Option<String>)>(
        "SELECT connection.id, local.mode, global.mode
         FROM public.connections connection
         LEFT JOIN LATERAL (
            SELECT COALESCE(state, CASE WHEN enabled THEN 'enabled' ELSE 'disabled' END) AS mode
            FROM public.connection_function_state
            WHERE connection_id = connection.id AND capability_kind = 'tool' AND function_name = $3
            FOR SHARE
         ) local ON true
         LEFT JOIN LATERAL (
            SELECT COALESCE(state, CASE WHEN enabled THEN 'enabled' ELSE 'disabled' END) AS mode
            FROM public.service_function_state
            WHERE service_id = $2 AND capability_kind = 'tool' AND function_name = $3
            FOR SHARE
         ) global ON true
         WHERE connection.agent_id = $1 AND connection.service_id = $2 AND connection.active
         ORDER BY connection.id LIMIT 2 FOR SHARE OF connection",
    )
    .bind(agent_id)
    .bind(service_id)
    .bind(read.name())
    .fetch_all(&mut **db)
    .await
    .map_err(|_| InferenceError::Storage)?;
    let [(connection_id, local, global)] = rows.as_slice() else {
        return Err(InferenceError::Forbidden);
    };
    let (mode, source) = resolve_policy(local.as_deref(), global.as_deref())?;
    Ok((
        PolicyScope {
            service_id,
            connection_id: *connection_id,
        },
        mode,
        source,
    ))
}

fn resolve_policy(
    connection: Option<&str>,
    service: Option<&str>,
) -> Result<(PolicyMode, PolicySource), InferenceError> {
    let (mode, source) = match (connection, service) {
        (Some(mode), _) => (mode, PolicySource::Connection),
        (None, Some(mode)) => (mode, PolicySource::Tool),
        (None, None) => ("enabled", PolicySource::Software),
    };
    let mode = match mode {
        "enabled" => PolicyMode::Enabled,
        "ask" => PolicyMode::Ask,
        "disabled" => PolicyMode::Disabled,
        _ => return Err(InferenceError::Forbidden),
    };
    Ok((mode, source))
}

/// Authorize the directory read through the existing enabled-only path.
pub(crate) async fn authorize(
    db: &mut Transaction<'_, Postgres>,
    agent_id: i32,
) -> Result<Binding, InferenceError> {
    authorize_read(db, agent_id, DirectoryRead::List).await
}

pub(crate) async fn authorize_read(
    db: &mut Transaction<'_, Postgres>,
    agent_id: i32,
    read: DirectoryRead,
) -> Result<Binding, InferenceError> {
    lock_active_manager(db, agent_id).await?;
    lock_internal_execute(db).await?;
    let (scope, mode, _) = lock_policy_for(db, agent_id, read).await?;
    if mode != PolicyMode::Enabled {
        return Err(InferenceError::Forbidden);
    }
    Ok(Binding {
        service_id: scope.service_id,
        connection_id: scope.connection_id,
    })
}

pub(crate) async fn lock_proposal_scope(
    db: &mut Transaction<'_, Postgres>,
    agent_id: i32,
    read: DirectoryRead,
) -> Result<PolicyScope, InferenceError> {
    if !DirectoryRead::APPROVAL_TOOLS.contains(&read) {
        return Err(InferenceError::Forbidden);
    }
    lock_active_manager(db, agent_id).await?;
    lock_internal_execute(db).await?;
    let (scope, mode, _) = lock_policy_for(db, agent_id, read).await?;
    (mode == PolicyMode::Ask)
        .then_some(scope)
        .ok_or(InferenceError::Forbidden)
}

async fn lock_active_manager(
    db: &mut Transaction<'_, Postgres>,
    agent_id: i32,
) -> Result<(), InferenceError> {
    let active_manager = sqlx::query_scalar::<_, bool>(
        "SELECT true FROM public.agents agent
         JOIN public.users manager ON manager.id = agent.user_id AND manager.is_active
         WHERE agent.id = $1 AND agent.deleted_at IS NULL
         FOR SHARE OF agent, manager",
    )
    .bind(agent_id)
    .fetch_optional(&mut **db)
    .await
    .map_err(|_| InferenceError::Storage)?;
    active_manager.map(|_| ()).ok_or(InferenceError::Forbidden)
}

pub(crate) async fn lock_internal_execute(
    db: &mut Transaction<'_, Postgres>,
) -> Result<(), InferenceError> {
    // Claude's Galaris MCP mount uses the internal tool runtime. Its live
    // execute policy is independent of the model driver's admission.
    let runtime_policy = sqlx::query_scalar::<_, Value>(
        "SELECT policy FROM public.harness_execution_configurations
         WHERE provider_code = 'internal' AND deleted_at IS NULL FOR SHARE",
    )
    .fetch_optional(&mut **db)
    .await
    .map_err(|_| InferenceError::Storage)?;
    if runtime_policy.is_some_and(|policy| {
        !policy.is_object()
            || policy.get("disabled_capabilities").is_some_and(|disabled| {
                disabled.as_array().is_none_or(|capabilities| {
                    capabilities
                        .iter()
                        .any(|name| name.as_str().is_none_or(|name| name == "execute"))
                })
            })
    }) {
        return Err(InferenceError::Forbidden);
    }

    Ok(())
}

#[derive(FromRow)]
struct TeamRow {
    id: i32,
    name: String,
    description: String,
    human_count: i64,
    agent_count: i64,
}

#[derive(Serialize)]
struct TeamEntry {
    id: i32,
    agent_id: Option<i32>,
    name: String,
    description: String,
    human_count: i64,
    agent_count: i64,
}

#[derive(Serialize)]
struct Page {
    items: Vec<TeamEntry>,
    count: usize,
    offset: i64,
    limit: i64,
    has_more: bool,
    next_offset: Option<i64>,
}

impl Binding {
    pub(crate) fn scope(self) -> PolicyScope {
        PolicyScope {
            service_id: self.service_id,
            connection_id: self.connection_id,
        }
    }

    pub(crate) async fn read(
        self,
        db: &mut Transaction<'_, Postgres>,
        read: DirectoryRead,
        arguments: serde_json::Map<String, Value>,
    ) -> Result<DirectoryReadOutcome, InferenceError> {
        let arguments = Value::Object(arguments);
        let invalid = |_| InferenceError::InvalidRequest("Invalid directory arguments.");
        match read {
            DirectoryRead::List => self
                .list(db, serde_json::from_value(arguments).map_err(invalid)?)
                .await
                .map(DirectoryReadOutcome::Page),
            DirectoryRead::Members => {
                members::list(db, serde_json::from_value(arguments).map_err(invalid)?).await
            }
            DirectoryRead::Agents => {
                agent_directory::list(db, serde_json::from_value(arguments).map_err(invalid)?)
                    .await
                    .map(DirectoryReadOutcome::Page)
            }
        }
    }

    pub(crate) async fn list(
        self,
        db: &mut Transaction<'_, Postgres>,
        arguments: TeamList,
    ) -> Result<String, InferenceError> {
        arguments.validate()?;
        let rows = sqlx::query_as::<_, TeamRow>(
            "SELECT team.id, left(team.name, 700) AS name, left(team.description, 1000) AS description,
                (SELECT count(*) FROM public.team_users member
                 JOIN public.users account ON account.id = member.user_id AND account.is_active
                 WHERE member.team_id = team.id) AS human_count,
                (SELECT count(*) FROM public.agent_teams member
                 JOIN public.agents agent ON agent.id = member.agent_id AND agent.deleted_at IS NULL
                 WHERE member.team_id = team.id) AS agent_count
             FROM public.agent_groups team
             WHERE team.deleted_at IS NULL AND strpos(lower(team.name), $1) > 0
             ORDER BY team.\"order\", team.name, team.id OFFSET $2 LIMIT $3",
        )
        .bind(arguments.search.trim().to_lowercase())
        .bind(arguments.offset)
        .bind(arguments.limit + 1)
        .fetch_all(&mut **db)
        .await
        .map_err(|_| InferenceError::Storage)?;
        page(rows, arguments.offset, arguments.limit)
    }
}

fn preview(value: &str, limit: usize) -> String {
    let value = value.replace("\r\n", "\n");
    let value = value
        .split_terminator([
            '\n', '\r', '\u{b}', '\u{c}', '\u{1c}', '\u{1d}', '\u{1e}', '\u{85}', '\u{2028}',
            '\u{2029}',
        ])
        .collect::<Vec<_>>()
        .join(" ");
    if value.chars().count() <= limit {
        return value;
    }
    let prefix: String = value.chars().take(limit - 3).collect();
    format!("{}...", prefix.trim_end())
}

fn page(rows: Vec<TeamRow>, offset: i64, limit: i64) -> Result<String, InferenceError> {
    let total = rows.len();
    let mut page = Page {
        items: Vec::new(),
        count: 0,
        offset,
        limit,
        has_more: false,
        next_offset: None,
    };
    let serialize = |page: &mut Page| {
        page.count = page.items.len();
        page.has_more = total > page.count;
        page.next_offset = page
            .has_more
            .then(|| offset.saturating_add(page.count as i64));
        serde_json::to_string(page).map_err(|_| InferenceError::Storage)
    };
    let mut result = serialize(&mut page)?;
    for row in rows.into_iter().take(limit as usize) {
        page.items.push(TeamEntry {
            id: row.id,
            agent_id: None,
            name: preview(&row.name, 200),
            description: preview(&row.description, 300),
            human_count: row.human_count,
            agent_count: row.agent_count,
        });
        let candidate = serialize(&mut page)?;
        if candidate.chars().count() > MAX_PAGE_CHARS {
            break;
        }
        result = candidate;
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    #[test]
    fn team_list_policy_preserves_connection_service_and_default_precedence() {
        use PolicyMode::*;
        use PolicySource::*;
        assert_eq!(resolve_policy(None, None), Ok((Enabled, Software)));
        assert_eq!(resolve_policy(None, Some("ask")), Ok((Ask, Tool)));
        assert_eq!(
            resolve_policy(Some("ask"), Some("disabled")),
            Ok((Ask, Connection))
        );
        assert_eq!(
            resolve_policy(Some("enabled"), Some("ask")),
            Ok((Enabled, Connection))
        );
        assert_eq!(
            resolve_policy(Some("disabled"), Some("enabled")),
            Ok((Disabled, Connection))
        );
        assert_eq!(
            resolve_policy(Some("unknown"), None),
            Err(InferenceError::Forbidden)
        );
    }

    #[tokio::test]
    #[ignore = "requires the synchronized disposable Rust integration database"]
    async fn postgres_team_list_policy_is_locked_and_ask_does_not_authorize()
    -> Result<(), Box<dyn std::error::Error>> {
        let settings = crate::core::settings::Settings::from_env()?;
        assert_eq!(settings.app_env, "test");
        assert_eq!(settings.database.name, "rust_test");
        let pool = crate::core::database::pool(&settings.database);
        sqlx::query(
            "INSERT INTO public.services (code, label, description, connection_schema)
             VALUES ('agent', 'Agent', '', '{}') ON CONFLICT (code) DO NOTHING",
        )
        .execute(&pool)
        .await?;
        let service: i32 =
            sqlx::query_scalar("SELECT id FROM public.services WHERE code = 'agent'")
                .fetch_one(&pool)
                .await?;
        let mut fixture = pool.begin().await?;
        let id = uuid::Uuid::new_v4().simple().to_string();
        let agent: i32 = sqlx::query_scalar(
            "WITH owner AS (
                INSERT INTO public.users (email, hashed_password, is_active)
                VALUES ($1, 'synthetic', true) RETURNING id
             ), title AS (
                INSERT INTO public.titles (label, gender) VALUES ('Fixture', 'N') RETURNING id
             )
             INSERT INTO public.agents (code, user_id, title_id, first_name, last_name)
             SELECT $2, owner.id, title.id, 'Fixture', 'Policy' FROM owner CROSS JOIN title
             RETURNING id",
        )
        .bind(format!("policy-{id}@example.invalid"))
        .bind(format!("policy-{id}"))
        .fetch_one(&mut *fixture)
        .await?;
        let connection: i32 = sqlx::query_scalar(
            "INSERT INTO public.connections (service_id, agent_id, active) VALUES ($1, $2, true) RETURNING id",
        ).bind(service).bind(agent).fetch_one(&mut *fixture).await?;
        sqlx::query(
            "INSERT INTO public.connection_function_state (connection_id, function_name, enabled, state)
             VALUES ($1, 'team_list', true, 'ask')",
        ).bind(connection).execute(&mut *fixture).await?;

        let lock_for_write = || {
            sqlx::query("SELECT id FROM public.services WHERE id = $1 FOR NO KEY UPDATE NOWAIT")
                .bind(service)
        };
        let mut observer = pool.begin().await?;
        lock_for_write().execute(&mut *observer).await?;
        observer.rollback().await?;

        assert_eq!(
            lock_policy(&mut fixture, agent).await?,
            (
                PolicyScope {
                    service_id: service,
                    connection_id: connection
                },
                PolicyMode::Ask,
                PolicySource::Connection,
            )
        );
        assert_eq!(
            authorize(&mut fixture, agent).await,
            Err(InferenceError::Forbidden)
        );
        let mut observer = pool.begin().await?;
        let blocked = lock_for_write().execute(&mut *observer).await.unwrap_err();
        assert_eq!(
            blocked
                .as_database_error()
                .and_then(|error| error.code())
                .as_deref(),
            Some("55P03")
        );
        observer.rollback().await?;
        fixture.rollback().await?;
        Ok(())
    }

    #[test]
    fn team_list_pages_preserve_the_python_contract_and_unicode_bound() {
        let rows = (1..=20)
            .map(|id| TeamRow {
                id,
                name: format!("Équipe {id}\r\nbleue"),
                description: "é".repeat(301),
                human_count: 2,
                agent_count: 3,
            })
            .collect();
        let response = page(rows, 5, 15).unwrap();
        assert!(response.chars().count() <= 4000);
        let value: Value = serde_json::from_str(&response).unwrap();
        assert!(value["has_more"] == true);
        assert_eq!(value["next_offset"], value["count"].as_i64().unwrap() + 5);
        assert_eq!(value["items"][0]["name"], "Équipe 1 bleue");
        assert!(value["items"][0]["agent_id"].is_null());
        assert_eq!(value["items"][0]["human_count"], 2);
        assert_eq!(
            value["items"][0]["description"].as_str().unwrap(),
            format!("{}...", "é".repeat(297))
        );
    }
}
