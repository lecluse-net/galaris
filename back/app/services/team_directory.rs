//! The Agent Service's shared team directory MCP read.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sqlx::{FromRow, Postgres, Transaction};

use crate::app::{
    agent::directory as agent_directory, connection::capabilities::State,
    harness::contracts::InferenceError,
};

pub(crate) use super::native_capabilities::lock_internal_execute;
use super::native_capabilities::{self, lock_active_manager};

pub(crate) mod approval;
pub(crate) mod members;
pub(crate) mod receipts;

pub(crate) const NAME: &str = native_capabilities::TEAM_LIST.name;
pub(crate) const WIRE_NAME: &str = "mcp__galaris__team_list";
pub(crate) const DESCRIPTION: &str = native_capabilities::TEAM_LIST.description;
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
    pub(crate) const WORK_APPROVAL_TOOLS: [Self; 3] = Self::ALL;
    pub(crate) const APPROVAL_TOOLS: [Self; 3] = Self::ALL;

    pub(crate) fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|read| read.name() == name)
    }

    pub(crate) fn from_wire_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|read| read.wire_name() == name)
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::List => NAME,
            Self::Members => native_capabilities::TEAM_MEMBERS.name,
            Self::Agents => native_capabilities::AGENT_LIST.name,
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
            Self::Members => native_capabilities::TEAM_MEMBERS.description,
            Self::Agents => native_capabilities::AGENT_LIST.description,
        }
    }

    pub(crate) fn schema(self) -> Value {
        match self {
            Self::List => input_schema(),
            Self::Members => members::input_schema(),
            Self::Agents => agent_directory::schema(),
        }
    }

    // The directory-only SDK transcript retains the provider's JSON. Use
    // the same declared types for admission, approval and receipt access.
    pub(crate) fn normalized(self, mut args: Map<String, Value>) -> Map<String, Value> {
        crate::app::mcp::arguments::normalize(&self.schema(), &mut args);
        args
    }

    pub(crate) fn member_team_id(args: &Map<String, Value>) -> Option<i64> {
        Self::Members.normalized(args.clone()).get("team_id")?.as_i64()
    }

    pub(crate) fn valid_arguments(self, value: &Value) -> bool {
        self.input(value.clone()).is_ok()
    }

    pub(crate) fn input(self, mut value: Value) -> Result<approval::DirectoryApprovalInput, InferenceError> {
        use approval::DirectoryApprovalInput as Input;
        let invalid = InferenceError::InvalidRequest("Invalid directory arguments.");
        let args = value.as_object_mut().ok_or(invalid)?;
        let schema = self.schema();
        if args.keys().any(|key| schema["properties"].get(key).is_none()) {
            return Err(invalid);
        }
        crate::app::mcp::arguments::normalize(&schema, args);
        match self {
            Self::List => {
                let args: TeamList = serde_json::from_value(value).map_err(|_| invalid)?;
                args.validate()?;
                Ok(Input::List(args))
            }
            Self::Members => {
                let args: members::TeamMembers = serde_json::from_value(value).map_err(|_| invalid)?;
                args.validate()?;
                Ok(Input::Members(args))
            }
            Self::Agents => {
                let args: agent_directory::AgentList = serde_json::from_value(value).map_err(|_| invalid)?;
                args.validate()?;
                Ok(Input::Agents(args))
            }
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

    pub(crate) const AGENTS: Self = Self { list:false,members:false,agents:true };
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
            "search": {"type": "string", "default": ""},
            "offset": {"type": "integer", "minimum": 0, "default": 0},
            "limit": {"type": "integer", "minimum": 1, "default": 50},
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
        if self.offset < 0 || self.limit < 1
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
    read: impl Into<approval::Action>,
) -> Result<(PolicyScope, PolicyMode, PolicySource), InferenceError> {
    let action = read.into();
    let code = if let approval::Action::Service(op) = action {
        op.service_code()
    } else if matches!(action, approval::Action::Console(_)) {
        "console"
    } else if matches!(action, approval::Action::SearchWeb | approval::Action::Browser(_)) {
        "browser"
    } else if let approval::Action::Inspect(item)=action {
        item.service()
    } else if action == approval::Action::CreateFile {
        super::builtin_documentation::FILE_SHARING
    } else {
        "agent"
    };
    let (service_id, connection_id) =
        native_capabilities::lock_native_account(db, agent_id, code).await?;
    let capability = match action {
        approval::Action::Connected(_) => return Err(InferenceError::Forbidden),
        approval::Action::Console(op) => op.tool().capability(),
        approval::Action::Browser(tool) => tool.capability(),
        approval::Action::SearchWeb => native_capabilities::search::SEARCH_WEB.capability(),
        approval::Action::MailProcess|approval::Action::MailChange(_)=>return Err(InferenceError::Forbidden),
        approval::Action::Service(item) => item.tool().capability(),
        approval::Action::Change(item) => item.tool().capability(),
        approval::Action::Inspect(item) => item.tool().capability(),
        approval::Action::CreateFile => native_capabilities::FILE_CREATE.capability(),
        approval::Action::List => native_capabilities::TEAM_LIST.capability(),
        approval::Action::Agents => native_capabilities::AGENT_LIST.capability(),
        approval::Action::Members => native_capabilities::TEAM_MEMBERS.capability(),
        approval::Action::SetHarness => native_capabilities::AgentReference::SetHarness
            .tool()
            .capability(),
        approval::Action::ResetHarness => native_capabilities::AgentReference::ResetHarness
            .tool()
            .capability(),
    };
    let current = native_capabilities::policy(db, service_id, connection_id, capability).await?;
    project_policy(service_id,connection_id,current)
}

pub(crate) async fn proposal_policy(db:&mut Transaction<'_,Postgres>,proposal:&approval::DirectoryApprovalProposal)
    -> Result<(PolicyScope, PolicyMode, PolicySource),InferenceError>{
    if let approval::DirectoryApprovalInput::Connected(op,args,_)=&proposal.arguments {
        let scope = proposal.scope;
        let current = native_capabilities::policy(db, scope.service_id, scope.connection_id, op.capability(args)?).await?;
        project_policy(scope.service_id, scope.connection_id, current)
    } else if let approval::DirectoryApprovalInput::Mail(mail)=&proposal.arguments{
        let current=native_capabilities::policy(db,mail.service,mail.account,mail.operation().tool().capability()).await?;
        project_policy(mail.service,mail.account,current)
    }else{
        lock_policy_for(db,proposal.agent_id,proposal.read()).await
    }
}

fn project_policy(service_id:i32,connection_id:i32,current:crate::app::connection::capabilities::Resolution<'_>)
    -> Result<(PolicyScope,PolicyMode,PolicySource),InferenceError>{
    let mode = match current.effective_state {
        State::Enabled => PolicyMode::Enabled,
        State::Ask => PolicyMode::Ask,
        State::Disabled => PolicyMode::Disabled,
        State::Default => return Err(InferenceError::Forbidden),
    };
    let source = match current.policy_source() {
        "connection" => PolicySource::Connection,
        "tool" => PolicySource::Tool,
        "software" => PolicySource::Software,
        _ => return Err(InferenceError::Forbidden),
    };
    Ok((
        PolicyScope {
            service_id,
            connection_id,
        },
        mode,
        source,
    ))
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
    let mut approval = native_capabilities::ConversationApproval { available: false, required: false };
    offer_read(db, agent_id, read, &mut approval).await
}

pub(crate) async fn offer_read(
    db: &mut Transaction<'_, Postgres>,
    agent_id: i32,
    read: DirectoryRead,
    approval: &mut native_capabilities::ConversationApproval,
) -> Result<Binding, InferenceError> {
    let (scope, mode, _) = work_directory_policy(db, agent_id, read).await?;
    match mode {
        PolicyMode::Enabled => (),
        PolicyMode::Ask if approval.available => approval.required = true,
        _ => return Err(InferenceError::Forbidden),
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
    lock_work_proposal_scope(db, agent_id, read).await
}

pub(crate) async fn lock_work_proposal_scope(
    db: &mut Transaction<'_, Postgres>,
    agent_id: i32,
    read: DirectoryRead,
) -> Result<PolicyScope, InferenceError> {
    let (scope, mode, _) = work_directory_policy(db, agent_id, read).await?;
    (mode == PolicyMode::Ask)
        .then_some(scope)
        .ok_or(InferenceError::Forbidden)
}

/// Revalidate the account after a decision may have changed its local mode.
/// The approval journal subsequently checks the exact mode and signed call.
pub(crate) async fn work_action_policy(
    db: &mut Transaction<'_, Postgres>,
    agent_id: i32,
    action: approval::Action,
) -> Result<(PolicyScope, PolicyMode, PolicySource), InferenceError> {
    lock_active_manager(db, agent_id).await?;
    lock_internal_execute(db).await?;
    lock_policy_for(db, agent_id, action).await
}

pub(crate) async fn work_directory_policy(
    db: &mut Transaction<'_, Postgres>,
    agent_id: i32,
    read: DirectoryRead,
) -> Result<(PolicyScope, PolicyMode, PolicySource), InferenceError> {
    if !DirectoryRead::WORK_APPROVAL_TOOLS.contains(&read) {
        return Err(InferenceError::Forbidden);
    }
    work_action_policy(db, agent_id, read.into()).await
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
        read.input(Value::Object(arguments))?.execute(db, self).await
    }

    pub(crate) async fn list(
        self,
        db: &mut Transaction<'_, Postgres>,
        arguments: TeamList,
    ) -> Result<String, InferenceError> {
        arguments.validate()?;
        let rows = sqlx::query_as::<_, TeamRow>(
            "SELECT team.id, team.name, team.description,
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
        .bind(arguments.limit.saturating_add(1))
        .fetch_all(&mut **db)
        .await
        .map_err(|_| InferenceError::Storage)?;
        page(rows, arguments.offset, arguments.limit)
    }
}

fn preview(value: &str) -> String {
    let Some(value) = crate::core::editorial::redact_secrets(value) else {
        return "[redacted]".to_owned();
    };
    let value = value.replace("\r\n", "\n");
    value
        .split_terminator([
            '\n', '\r', '\u{b}', '\u{c}', '\u{1c}', '\u{1d}', '\u{1e}', '\u{85}', '\u{2028}',
            '\u{2029}',
        ])
        .collect::<Vec<_>>()
        .join(" ")
}

fn page(rows: Vec<TeamRow>, offset: i64, limit: i64) -> Result<String, InferenceError> {
    let total = rows.len();
    let items = rows
        .into_iter()
        .take(limit as usize)
        .map(|row| TeamEntry {
            id: row.id,
            agent_id: None,
            name: preview(&row.name),
            description: preview(&row.description),
            human_count: row.human_count,
            agent_count: row.agent_count,
        })
        .collect::<Vec<_>>();
    let count = items.len();
    let has_more = total > count;
    serde_json::to_string(&Page {
        items,
        count,
        offset,
        limit,
        has_more,
        next_offset: has_more.then(|| offset.saturating_add(count as i64)),
    })
    .map_err(|_| InferenceError::Storage)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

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

        use crate::app::connection::capabilities::{Level, write};
        let declaration = native_capabilities::TEAM_LIST.capability();
        let scope = PolicyScope {
            service_id: service,
            connection_id: connection,
        };
        let name = format!("{}-{id}", "é".repeat(701));
        let description = "文".repeat(1_001);
        sqlx::query("INSERT INTO public.agent_groups(name, description) VALUES($1,$2)")
            .bind(&name)
            .bind(format!("{description} token=synthetic-secret end"))
            .execute(&mut *fixture)
            .await?;
        for (global, local, expected_mode, expected_source) in [
            (
                State::Default,
                State::Default,
                PolicyMode::Enabled,
                PolicySource::Software,
            ),
            (
                State::Ask,
                State::Default,
                PolicyMode::Ask,
                PolicySource::Tool,
            ),
            (
                State::Disabled,
                State::Ask,
                PolicyMode::Ask,
                PolicySource::Connection,
            ),
            (
                State::Ask,
                State::Enabled,
                PolicyMode::Enabled,
                PolicySource::Connection,
            ),
            (
                State::Enabled,
                State::Disabled,
                PolicyMode::Disabled,
                PolicySource::Connection,
            ),
        ] {
            write(
                &mut fixture,
                connection,
                service,
                declaration,
                Level::Service {
                    inherit_connection: false,
                },
                global,
            )
            .await
            .expect("store global team policy");
            write(
                &mut fixture,
                connection,
                service,
                declaration,
                Level::Connection,
                local,
            )
            .await
            .expect("store local team policy");
            assert_eq!(
                lock_policy(&mut fixture, agent).await?,
                (scope, expected_mode, expected_source)
            );
            if expected_mode == PolicyMode::Enabled {
                let binding = authorize(&mut fixture, agent).await?;
                let arguments = TeamList { search: id.clone(), ..Default::default() };
                let response = binding.list(&mut fixture, arguments).await?;
                let page: Value = serde_json::from_str(&response)?;
                assert_eq!(page["items"][0]["name"], name);
                assert_eq!(page["items"][0]["description"], format!("{description} token=[redacted] end"));
                assert!(!response.contains("synthetic-secret"));
            } else {
                assert_eq!(authorize(&mut fixture, agent).await, Err(InferenceError::Forbidden));
            }
        }
        fixture.rollback().await?;
        Ok(())
    }

    #[test]
    fn team_list_pages_preserve_the_requested_count_and_all_unicode_text() {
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
        assert!(response.chars().count() > 4000);
        let value: Value = serde_json::from_str(&response).unwrap();
        assert_eq!(value["count"], 15);
        assert_eq!(value["has_more"], true);
        assert_eq!(value["next_offset"], value["count"].as_i64().unwrap() + 5);
        assert_eq!(value["items"][0]["name"], "Équipe 1 bleue");
        assert!(value["items"][0]["agent_id"].is_null());
        assert_eq!(value["items"][0]["human_count"], 2);
        assert_eq!(
            value["items"][0]["description"].as_str().unwrap(),
            "é".repeat(301)
        );
    }
}
