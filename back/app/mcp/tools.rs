//! Explicit registry of native tools for a visible MCP principal.
//! Each domain retains its policy and operation. Discovery never issues a grant.

use super::arguments::unknown_fields;
use serde_json::{Map, Value, json};
use sqlx::{Postgres, Transaction};
use std::{collections::BTreeMap, sync::{LazyLock, OnceLock}};

use crate::{
    app::{
        agent::directory::management as agent_management,
        contact::mcp as contact,
        file_share::documentation_navigation::{self, Error as NavigationError},
        harness::contracts::InferenceError,
        project::mcp as project,
        services::native_capabilities::{self as caps, PROJECT, enabled_project_tools},
        services::{
            delegated_connections,
            native_capabilities::{SERVICE_CONNECTION_LIST, SERVICE_GET, SERVICE_LIST},
            service_catalogue, service_detail, service_reads,
            team_directory::{Binding, DirectoryRead, authorize_read},
        },
        skill::mcp as skill,
    },
    core::{http::ApiError, params::crypto::Encryption},
};

use super::{
    documentation::{self, EmbeddedSearch, Operation, PendingSearch, ReadOutcome, Sources},
    principal::Principal,
};

mod approval;
pub(super) mod delegation;
use crate::app::services::team_directory::approval::inspection;
use crate::app::services::native_capabilities::calendar::Operation as CalendarRead;
pub(super) mod inventory;
mod voices;
#[cfg(target_os = "linux")]
mod file_search;
mod mail;
pub(super) mod search;
pub(super) use approval::control;
pub(super) use voices::VoicePlan;
pub(super) fn may_reserve(name: &str) -> bool {
    // mail_get may propose mail_process for the selected receipt. Acquire
    // the same identity lock before taking the receipt lock in both paths.
    name == "mail_get" || !matches!(name, "file_create" | "search_web")
        && crate::app::services::team_directory::approval::Action::from_name(name).is_some()
}
const ARGUMENT_WARNING: &str = "galaris.tool-arguments/v1";
const NOT_AVAILABLE: &str = "Tool not available for this agent";

#[derive(Clone, Copy)]
enum Tool {
    AdminChange(caps::ServiceChange),
    Process(caps::ProcessRead),
    Topic(crate::app::topic::tools::Operation),
    Lab(caps::LabRead),
    Calendar(CalendarRead),
    Mail(caps::mail::Read),
    Upcoming,
    AdminRead(caps::ServiceRead),
    WorkControl(caps::WorkControl),
    WorkUpdate,
    WorkGet,
    Inspect(caps::Inspection),
    AgentReference(caps::AgentReference),
    Skill(skill::Read),
    DocumentRead(caps::DocumentRead),
    Analysis,
    #[cfg(target_os="linux")]
    Pdf,
    AgentGet,
    Directory(DirectoryRead),
    Contact(contact::Tool),
    ServiceList,
    ServiceGet,
    ServiceConnectionList,
    Documentation(Operation),
    NavigateDocumentation(documentation_navigation::Tool),
}

enum Authorized {
    Process(caps::ProcessRead),
    Topic(crate::app::topic::tools::Operation),
    Lab(caps::LabRead),
    Calendar(crate::app::calendar::mcp::Permit),
    Mail,
    Upcoming(Option<uuid::Uuid>),
    AdminRead(service_reads::Permit),
    WorkEffect(crate::app::work::progress::external::Permit),
    WorkGet((uuid::Uuid, i32)),
    Inspect(caps::Inspection, inspection::Grant),
    AgentReference(agent_management::Permit),
    Skill(skill::Permit),
    DocumentRead(crate::app::document::mcp_reads::Permit),
    Analysis(crate::app::llm::analysis_read::Permit),
    #[cfg(target_os="linux")]
    Pdf,
    AgentGet,
    Directory(DirectoryRead, Binding),
    Contact(contact::Permit),
    ServiceList(service_catalogue::Permit),
    ServiceGet(service_detail::Permit),
    ServiceConnectionList(delegated_connections::Permit),
    Documentation,
    NavigateDocumentation(documentation_navigation::Permit),
}

// Only code-defined declarations are shared. Discovery keeps registration
// order, checks access in the current transaction and edits its own copy.
struct Registration {
    tool: Tool,
    definition: OnceLock<Value>,
}

static REGISTRY: LazyLock<BTreeMap<&'static str, Registration>> = LazyLock::new(|| {
    Tool::registered()
        .map(|tool| (tool.name(), Registration { tool, definition: OnceLock::new() }))
        .collect()
});

pub(super) fn describe(name: &str) -> Option<Value> {
    if name == caps::WORK_RUN.name {
        return Some(delegation::definition());
    }
    if name == caps::WORK_LIST.name {
        return Some(json!({
            "name":name,"inputSchema":crate::app::work::progress::conversation::schema(true),
            "annotations":{"readOnlyHint":true,"destructiveHint":false,"idempotentHint":true}
        }));
    }
    REGISTRY.get(name).map(|entry| entry.tool.definition())
}

impl Tool {
    fn registered() -> impl Iterator<Item = Self> {
        Self::ALL
            .into_iter()
            .chain(caps::DocumentRead::ALL.map(Self::DocumentRead))
            .chain(caps::ProcessRead::ALL.map(Self::Process))
            .chain(crate::app::topic::tools::Operation::ALL.map(Self::Topic))
            .chain(caps::LabRead::ALL.map(Self::Lab))
            .chain(caps::mail::Read::ALL.map(Self::Mail))
            .chain([
                CalendarRead::List,
                CalendarRead::Events,
                CalendarRead::Availability,
                CalendarRead::Slots,
                CalendarRead::Detail,
                CalendarRead::Actions,
            ].map(Self::Calendar))
            .chain(caps::ServiceRead::ALL.map(Self::AdminRead))
            .chain(caps::ServiceChange::ALL.into_iter()
                .filter(|op| *op != caps::ServiceChange::AudioMessage)
                .map(Self::AdminChange))
            .chain(caps::WorkControl::ALL.map(Self::WorkControl))
            .chain([Self::WorkGet, Self::WorkUpdate, #[cfg(target_os="linux")] Self::Pdf])
            .chain(caps::Inspection::ALL.map(Self::Inspect))
            .chain(
                caps::Reference::ALL
                    .map(|op| Self::AgentReference(caps::AgentReference::Change(op))),
            )
            .chain(
                caps::AccountRead::ALL
                    .map(|read| Self::AgentReference(caps::AgentReference::Account(read))),
            )
    }
    const ALL: [Self; 28] = [
        Self::Upcoming,
        Self::Directory(DirectoryRead::List),
        Self::Directory(DirectoryRead::Agents),
        Self::Directory(DirectoryRead::Members),
        Self::Analysis,
        Self::AgentGet,
        Self::AgentReference(caps::AgentReference::Options),
        Self::AgentReference(caps::AgentReference::Titles),
        Self::AgentReference(caps::AgentReference::Groups),
        Self::AgentReference(caps::AgentReference::Memberships),
        Self::AgentReference(caps::AgentReference::Harness),
        Self::AgentReference(caps::AgentReference::Blockers),
        Self::AgentReference(caps::AgentReference::SetHarness),
        Self::AgentReference(caps::AgentReference::ResetHarness),
        Self::Skill(skill::Read::List),
        Self::Skill(skill::Read::Guide),
        Self::Contact(contact::Tool::List),
        Self::Contact(contact::Tool::Get),
        Self::Contact(contact::Tool::Create),
        Self::Contact(contact::Tool::Update),
        Self::ServiceList,
        Self::ServiceGet,
        Self::ServiceConnectionList,
        Self::Documentation(Operation::Catalogue),
        Self::Documentation(Operation::Search),
        Self::Documentation(Operation::ReadSource),
        Self::NavigateDocumentation(documentation_navigation::Tool::Info),
        Self::NavigateDocumentation(documentation_navigation::Tool::List),
    ];

    fn name(self) -> &'static str {
        match self {
            Self::Inspect(q) => q.tool().name,
            Self::AgentReference(query) => query.tool().name,
            Self::Skill(read) => read.declaration().name,
            Self::DocumentRead(op) => op.tool().name,
            Self::Analysis => caps::ANALYSIS_GET.name,
            Self::WorkControl(op) => op.tool().name,
            Self::WorkUpdate => caps::WORK_UPDATE.name,
            Self::WorkGet => caps::WORK_GET.name,
            #[cfg(target_os="linux")]
            Self::Pdf=>caps::FILE_TO_PDF.name,
            Self::AgentGet => caps::AGENT_GET.name,
            Self::Directory(read) => read.name(),
            Self::Contact(tool) => tool.declaration().name,
            Self::ServiceList => SERVICE_LIST.name,
            Self::AdminChange(op) => op.tool().name,
            Self::Process(op) => op.tool().name,
            Self::Topic(op) => op.name(),
            Self::Lab(op) => op.tool().name,
            Self::Calendar(op) => op.tool().name,
            Self::Mail(op) => op.tool().name,
            Self::Upcoming => caps::MEMORY_UPCOMING.name,
            Self::AdminRead(op) => op.tool().name,
            Self::ServiceGet => SERVICE_GET.name,
            Self::ServiceConnectionList => SERVICE_CONNECTION_LIST.name,
            Self::Documentation(tool) => tool.name(),
            Self::NavigateDocumentation(tool) => tool.declaration().name,
        }
    }

    fn definition(self) -> Value {
        self.template().clone()
    }

    fn template(self) -> &'static Value {
        REGISTRY[self.name()].definition.get_or_init(|| self.build_definition())
    }

    fn schema(self) -> &'static Value {
        &self.template()["inputSchema"]
    }

    fn build_definition(self) -> Value {
        let (title, description) = match self {
            Self::WorkControl(op) => (
                op.tool().name,
                "Control a separate personal Work for this agent and requester using its exact galaris://work/<uuid> URI. Requires a unique operation_id UUID in _meta.galaris.execution/v1. Excludes subtrees, conversations, projects and the current Work.",
            ),
            Self::WorkUpdate => ("Update Work progress", caps::WORK_UPDATE.description),
            Self::WorkGet => (
                "Read Work",
                "Read the Work for this run or one of its directly delegated children. Supply the exact galaris://work/<uuid> URI.",
            ),
            Self::Inspect(q) => (q.tool().name, q.tool().description),
            Self::AgentReference(query) => (query.tool().name, query.tool().description),
            Self::Skill(read) => (read.declaration().name, read.declaration().description),
            Self::Documentation(Operation::ReadSource) => (
                "File Read",
                "Read a resource by its exact URI from file_list or an agent profile. Use avatar_uri for base64 images up to 1 MiB. Packaged documentation also requires documentation_catalog.",
            ),
            Self::DocumentRead(op) => (op.tool().name, op.tool().description),
            Self::Analysis => ("Document Analysis Get", caps::ANALYSIS_GET.description),
            #[cfg(target_os="linux")]
            Self::Pdf=>("Convert to PDF",caps::FILE_TO_PDF.description),
            Self::AgentGet => ("Agent Get", caps::AGENT_GET.description),
            Self::Directory(read) => (
                match read {
                    DirectoryRead::List => "Team List",
                    DirectoryRead::Members => "Team Members",
                    DirectoryRead::Agents => "Agent List",
                },
                read.description(),
            ),
            Self::ServiceList => ("List Services", SERVICE_LIST.description),
            Self::AdminChange(op) => (op.tool().name, op.tool().description),
            Self::Process(op) => (op.tool().name, op.tool().description),
            Self::Topic(op) => return op.definition(),
            Self::Lab(op) => (op.tool().name, op.tool().description),
            Self::Calendar(op) => (op.tool().name, op.tool().description),
            Self::Mail(op) => (op.tool().name, op.tool().description),
            Self::Upcoming => ("Upcoming memories", caps::MEMORY_UPCOMING.description),
            Self::AdminRead(op) => (op.tool().name, op.tool().description),
            Self::ServiceGet => ("Read Service", SERVICE_GET.description),
            Self::ServiceConnectionList => (
                "List Service Connections",
                SERVICE_CONNECTION_LIST.description,
            ),
            Self::Contact(tool) => (
                match tool {
                    contact::Tool::List => "Contact List",
                    contact::Tool::Get => "Contact Get",
                    contact::Tool::Create => "Contact Create",
                    contact::Tool::Update => "Contact Update",
                },
                tool.declaration().description,
            ),
            Self::Documentation(tool) => (tool.title(), tool.description()),
            Self::NavigateDocumentation(tool) => (
                match tool {
                    documentation_navigation::Tool::Info => "File Info",
                    documentation_navigation::Tool::List => "File List",
                },
                tool.declaration().description,
            ),
        };
        let write = self.name()==caps::FILE_TO_PDF.name || matches!(self, Self::AdminChange(_))
            || matches!(self, Self::WorkUpdate | Self::WorkControl(_))
            || matches!(
                self,
                Self::AgentReference(
                    caps::AgentReference::SetHarness
                        | caps::AgentReference::ResetHarness
                        | caps::AgentReference::Change(_)
                ) | Self::Mail(caps::mail::Read::Process | caps::mail::Read::Change(_)) | Self::Contact(contact::Tool::Create | contact::Tool::Update)
            );
        let output = if matches!(self,Self::Process(op) if op.array())
            || matches!(self, Self::Mail(caps::mail::Read::Folders))
            || matches!(self, Self::Calendar(CalendarRead::List | CalendarRead::Slots | CalendarRead::Actions))
            || matches!(
                self,
                Self::AdminChange(caps::ServiceChange::Process(caps::ProcessChange::Sync))
            ) {
            json!({"properties":{"result":{"items":{"additionalProperties":true,"type":"object"},"type":"array"}},"required":["result"],"type":"object","x-fastmcp-wrap-result":true})
        } else if matches!(self, Self::AdminChange(caps::ServiceChange::Skill(op)) if !op.auxiliary()) || matches!(self, Self::Inspect(op) if op.structured())
            || matches!(
                self,
                Self::AdminChange(
                    caps::ServiceChange::Process(_)
                        | caps::ServiceChange::Generation(_)
                        | caps::ServiceChange::AnalysisStart
                        | caps::ServiceChange::PdfPage
                        | caps::ServiceChange::AnalysisCancel
                        | caps::ServiceChange::Calendar(_)
                        | caps::ServiceChange::Goal(_)
                        | caps::ServiceChange::Topic(_)|caps::ServiceChange::Lab(_)
                )
            )
            || matches!(
                self,
                Self::Contact(_)
                    | Self::AgentReference(_)
                    | Self::Process(_)
                    | Self::Topic(_)
                    | Self::Lab(_)
                    | Self::Calendar(_)
                    | Self::Mail(_)
                    | Self::Analysis
                    | Self::WorkControl(_)
                    | Self::WorkGet
                    | Self::WorkUpdate
            )
        {
            json!({"type": "object", "additionalProperties": true})
        } else {
            json!({
                "type": "object", "properties": {"result": {"type": "string"}},
                "required": ["result"], "x-fastmcp-wrap-result": true
            })
        };
        json!({
            "name": self.name(), "title": title, "description": description,
            "inputSchema": self.build_schema(),
            "outputSchema": output,
            "annotations": {"readOnlyHint": !write, "destructiveHint": matches!(self,Self::AdminChange(op) if op!=caps::ServiceChange::Create)||matches!(self, Self::WorkControl(_)|Self::Contact(contact::Tool::Update))||matches!(self,Self::AgentReference(caps::AgentReference::Change(op)) if !op.creation()), "idempotentHint": !write||matches!(self,Self::WorkUpdate | Self::AdminChange(caps::ServiceChange::AnalysisCancel))||matches!(self,Self::AgentReference(caps::AgentReference::Change(op)) if !op.creation()), "openWorldHint": false}
        })
    }

    fn build_schema(self) -> Value {
        match self {
            Self::WorkControl(op) => op.schema(),
            Self::WorkUpdate => crate::app::work::progress::schema(),
            Self::WorkGet => {
                json!({"type":"object","properties":{"work_id":{"type":"string"}},"required":["work_id"],"additionalProperties":false})
            }
            Self::DocumentRead(op) => crate::app::document::mcp_reads::schema(op),
            Self::Analysis => crate::app::llm::analysis_read::schema(),
            #[cfg(target_os="linux")]
            Self::Pdf=>crate::app::file_share::pdf::schema(),
            Self::AgentGet => {
                json!({"type":"object","properties":{"agent_id":{"type":"integer"}},"required":["agent_id"],"additionalProperties":false})
            }
            Self::Inspect(q) => q.schema(),
            Self::AgentReference(query) => agent_management::schema(query),
            Self::Skill(read) => read.schema(),
            Self::Directory(read) => read.schema(),
            Self::Contact(tool) => contact::schema(tool),
            Self::ServiceList => service_catalogue::schema(),
            Self::AdminChange(op) => crate::app::services::service_change::schema(op),
            Self::Process(op) => crate::app::process::mcp::schema(op),
            Self::Topic(op) => op.definition()["inputSchema"].take(),
            Self::Lab(op) => crate::app::lab::mcp::schema(op),
            Self::Calendar(op) => crate::app::calendar::mcp::schema(op),
            Self::Mail(op) => op.schema(),
            Self::Upcoming => crate::app::memory::upcoming::schema(),
            Self::AdminRead(op) => service_reads::schema(op),
            Self::ServiceGet => service_detail::schema(),
            Self::ServiceConnectionList => delegated_connections::schema(),
            Self::Documentation(Operation::ReadSource) => {
                let mut schema = Operation::ReadSource.schema();
                schema["properties"]["uri"]["description"] = json!(
                    "Exact resource URI, including galaris://agent/<id>/avatar or a packaged documentation source."
                );
                schema
            }
            Self::Documentation(tool) => tool.schema(),
            Self::NavigateDocumentation(tool) => documentation_navigation::schema(tool),
        }
    }

    fn personal_read(self) -> bool {
        matches!(
            self,
            Self::WorkGet
                | Self::Skill(_)
                | Self::Contact(contact::Tool::List | contact::Tool::Get)
                | Self::ServiceList
                | Self::ServiceGet
                | Self::ServiceConnectionList
                | Self::Documentation(Operation::ReadSource | Operation::Catalogue)
                | Self::NavigateDocumentation(_)
        )
    }

    async fn authorize(
        self,
        tx: &mut Transaction<'_, Postgres>,
        principal: &Principal,
    ) -> Result<Option<Authorized>, ApiError> {
        if !(principal.internal_driver
            || principal.task.is_some()
                && (self.personal_read()
                    || matches!(self, Self::WorkUpdate | Self::WorkControl(_)))
            || principal.managed && matches!(self, Self::Directory(_) | Self::AgentGet))
        {
            return Ok(None);
        }
        let result = match self {
            Self::WorkUpdate | Self::WorkControl(_) => {
                let (true, Some(task)) = (principal.managed, principal.task) else {
                    return Ok(None);
                };
                crate::app::work::progress::external::authorize(
                    tx,
                    principal.agent_id,
                    task,
                    match self {
                        Self::WorkControl(op) => Some(op),
                        _ => None,
                    },
                )
                .await
                .map(Authorized::WorkEffect)
            }
            Self::WorkGet => {
                let (true, Some(task)) = (principal.managed, principal.task) else {
                    return Ok(None);
                };
                caps::work_progress_access(tx, principal.agent_id, true)
                    .await
                    .map(|_| Authorized::WorkGet(task))
            }
            Self::Inspect(op) => inspection::enabled(tx, principal.agent_id, op)
                .await
                .map(|p| Authorized::Inspect(op, p)),
            Self::Skill(read) => read.authorize(tx, principal.agent_id)
                .await
                .map(Authorized::Skill),
            Self::AgentReference(
                caps::AgentReference::SetHarness
                | caps::AgentReference::ResetHarness
                | caps::AgentReference::Change(_),
            ) => return Ok(None),
            Self::AgentReference(query) => {
                agent_management::Permit::authorize(tx, principal.agent_id, query)
                    .await
                    .map(|(_, _, p)| Authorized::AgentReference(p))
            }
            Self::Documentation(Operation::ReadSource) => {
                caps::documentation_accounts(tx, principal.agent_id, "file_read")
                    .await
                    .map(|_| Authorized::Documentation)
            }
            Self::DocumentRead(op) => crate::app::document::mcp_reads::authorize(
                tx,
                principal.agent_id,
                principal.task.map(|(_, user)| user),
                principal.task.map(|(work, _)| work),
                op,
            )
            .await
            .map(|permit| Authorized::DocumentRead(permit.with_private_memory(
                principal.internal_driver && !principal.managed && principal.task.is_none(),
            ))),
            Self::Analysis => {
                crate::app::llm::analysis_read::authorize(tx, principal.agent_id, principal.task)
                    .await
                    .map(Authorized::Analysis)
            }
            #[cfg(target_os="linux")]
            Self::Pdf=>caps::pdf_access(tx,principal.agent_id).await.map(|_|Authorized::Pdf),
            Self::AgentGet => caps::agent_get_access(tx, principal.agent_id)
                .await
                .map(|_| Authorized::AgentGet),
            Self::Directory(read) => authorize_read(tx, principal.agent_id, read)
                .await
                .map(|binding| Authorized::Directory(read, binding)),
            Self::Contact(tool) => contact::authorize(tx, principal.agent_id, tool)
                .await
                .map(Authorized::Contact),
            Self::ServiceList => service_catalogue::authorize(tx, principal.agent_id)
                .await
                .map(Authorized::ServiceList),
            Self::AdminChange(_) => return Ok(None),
            Self::Process(op) => op
                .account(tx, principal.agent_id)
                .await
                .map(|_| Authorized::Process(op)),
            Self::Topic(crate::app::topic::tools::Operation::Create) if principal.managed => return Ok(None),
            Self::Topic(op) => op
                .account(tx, principal.agent_id)
                .await
                .map(|_| Authorized::Topic(op)),
            Self::Lab(op) => op
                .account(tx, principal.agent_id)
                .await
                .map(|_| Authorized::Lab(op)),
            Self::Calendar(op) => Box::pin(crate::app::calendar::mcp::Permit::admit(
                tx, principal.agent_id, op, false,
            ))
            .await
            .map(Authorized::Calendar),
            Self::Mail(op) => op.admit(tx, principal.agent_id).await.map(|_| Authorized::Mail),
            Self::Upcoming => async {
                let agent = principal.agent_id;
                caps::memory_account(tx, agent).await?.ok_or(InferenceError::Forbidden)?;
                let contact = match principal.task {
                    Some((id, user)) => crate::app::memory::FileOrigin::Work(id).contact(tx, agent, user).await?,
                    None => None,
                };
                Ok(Authorized::Upcoming(contact))
            }.await,
            Self::AdminRead(op) => service_reads::authorize(tx, principal.agent_id, op)
                .await
                .map(Authorized::AdminRead),
            Self::ServiceGet => service_detail::authorize(tx, principal.agent_id)
                .await
                .map(Authorized::ServiceGet),
            Self::ServiceConnectionList => delegated_connections::authorize(tx, principal.agent_id)
                .await
                .map(Authorized::ServiceConnectionList),
            Self::Documentation(tool) => {
                return match tool.admit(tx, principal.agent_id).await {
                    Ok(_) => Ok(Some(Authorized::Documentation)),
                    Err(documentation::Error::Denied) => Ok(None),
                    Err(_) => Err(ApiError::internal()),
                };
            }
            Self::NavigateDocumentation(tool) => {
                documentation_navigation::authorize(tx, principal.agent_id, tool)
                    .await
                    .map(Authorized::NavigateDocumentation)
            }
        };
        match result {
            Ok(binding) => Ok(Some(binding)),
            Err(InferenceError::Forbidden | InferenceError::Unavailable(_)) => Ok(None),
            Err(_) => Err(ApiError::internal()),
        }
    }
}

pub(super) async fn console_probe(
    tx: &mut Transaction<'_, Postgres>,
    principal: &Principal,
    encryption: Option<&Encryption>,
) -> Result<Option<crate::app::console::Probe>, ApiError> {
    let Some(key) = encryption else { return Ok(None) };
    if !principal.internal_driver || principal.managed || principal.task.is_some() {
        return Ok(None);
    }
    match Box::pin(crate::app::console::Probe::admit(tx, key, principal.agent_id)).await {
        Ok(probe) => Ok(Some(probe)),
        Err(InferenceError::Storage) => Err(ApiError::internal()),
        Err(_) => Ok(None),
    }
}

fn console_definition() -> Value {
    let tool = &caps::console::STATUS;
    json!({"name":tool.name,"description":tool.description,
        "inputSchema":{"type":"object","properties":{},"additionalProperties":false}})
}

fn search_definition() -> Value {
    let tool = &caps::search::SEARCH_WEB;
    json!({"name":tool.name,"description":tool.description,"inputSchema":caps::search::schema()})
}

pub(super) async fn list(
    tx: &mut Transaction<'_, Postgres>,
    principal: &Principal,
    encryption: Option<&Encryption>,
) -> Result<Vec<Value>, ApiError> {
    caps::Catalogue::new(tx, principal.agent_id).scope(async {
        let tools = list_authorized(tx, principal, encryption).await?;
        match caps::Catalogue::finish(tx).await {
            Ok(()) => Ok(tools),
            Err(InferenceError::Forbidden) => Ok(Vec::new()),
            Err(_) => Err(ApiError::internal()),
        }
    }).await
}

async fn list_authorized(
    tx: &mut Transaction<'_, Postgres>,
    principal: &Principal,
    encryption: Option<&Encryption>,
) -> Result<Vec<Value>, ApiError> {
    let mut tools = Vec::new();
    if search::account(tx,principal).await?.is_some() {
        tools.push(search_definition());
    }
    if Box::pin(console_probe(tx, principal, encryption)).await?.is_some() {
        tools.push(console_definition());
    }
    #[cfg(target_os="linux")]
    if principal.internal_driver && !principal.managed && principal.task.is_none() {
        tools.extend(
            crate::app::multimedia::analysis::available(tx, principal.agent_id)
                .await
                .map_err(|_| ApiError::internal())?,
        );
    }
    if principal.managed && principal.task.is_some() && encryption.is_some() {
        match crate::app::work::native_text::delegation::account(tx, principal.agent_id).await {
            Ok(_) => tools.push(delegation::definition()),
            Err(InferenceError::Forbidden | InferenceError::Unavailable(_)) => {}
            Err(_) => return Err(ApiError::internal()),
        }
    }
    let mut discovery = approval::Discovery::default();
    for tool in Tool::registered() {
        if (!matches!(tool, Tool::ServiceGet | Tool::AdminRead(_) | Tool::Calendar(_) | Tool::Upcoming | Tool::Mail(_)) || encryption.is_some())
            && (tool.authorize(tx, principal).await?.is_some()
                || approval::offered(tx, principal, tool, encryption, Some(&mut discovery)).await?)
        {
            let mut definition = tool.definition();
            if (principal.task.is_some() || principal.internal_driver)
                && matches!(
                    tool,
                    Tool::Documentation(Operation::ReadSource) | Tool::NavigateDocumentation(_)
                )
            {
                let description = "List galaris://agent/, galaris://goal/ or galaris://goal_cycle/ and use exact returned URIs for file_info and file_read. Documentation requires documentation_catalog. Use document://folders/ for listing and exact document:// or data:// URIs with both user and agent access. Work can also read its own Data creations.";
                let description = if principal.managed {
                    description.to_owned()
                } else {
                    format!(
                        "{description} List file:// for your private files. Pass the exact file://<uuid> to file_info or file_read. List galaris:// for Work, contacts, code, conversations, project tasks, calendars, topics, processes and skills. Use file_info or file_read on exact memory://<uuid> results for private text memories. For external Messenger attachments, pass the exact received URI to file_info or file_read. Binary reads return base64. For native process runs, file_read accepts selector /nodes/<page> or /events/<cursor>."
                    )
                };
                definition["description"] = json!(description);
                definition["inputSchema"]["properties"]["uri"]["description"] = json!(description);
            }
            tools.push(definition);
        }
    }
    if principal.internal_driver {
        if inventory::admit(tx, principal).await?.is_some() {
            tools.push(inventory::definition());
        }
        match enabled_project_tools(tx, principal.agent_id).await {
            Ok(allowed) => tools.extend(allowed.into_iter().map(project::definition)),
            Err(InferenceError::Forbidden) => {}
            Err(_) => return Err(ApiError::internal()),
        }
    }
    Ok(tools)
}

pub(super) async fn attachment_plan(
    tx: &mut Transaction<'_, Postgres>,
    principal: &Principal,
    tool: &str,
    args: &Map<String, Value>,
) -> Result<Option<(caps::DocumentationAccounts, crate::app::file_share::archive_read::Plan)>, ApiError> {
    if !principal.internal_driver || principal.managed || principal.task.is_some() {
        return Ok(None);
    }
    let result = async {
        let accounts = caps::documentation_accounts(tx, principal.agent_id, tool).await?;
        let plan = crate::app::file_share::archive_read::Plan::prepare(tx, principal.agent_id, tool, args).await?;
        Ok((accounts, plan))
    }.await;
    match result {
        Ok(pair) => Ok(Some(pair)),
        Err(InferenceError::Storage) => Err(ApiError::internal()),
        Err(_) => Ok(None),
    }
}

pub(super) enum Dispatch {
    Attachment(caps::DocumentationAccounts, Box<crate::app::file_share::archive_read::Plan>, Map<String, Value>, Option<Value>),
    SearchWeb(Box<search::Pending>),
    ConsoleStatus(Box<crate::app::console::Probe>),
    #[cfg(target_os="linux")]
    MediaAnalysis(Box<crate::app::multimedia::analysis::Plan>),
    Deferred(Box<crate::app::services::team_directory::approval::dispatch::Job>),
    Voices(Box<VoicePlan>),
    #[cfg(target_os = "linux")]
    FileSearch(Box<file_search::Pending>,Box<crate::app::llm::embedding_router::Accepted>),
    Mail(Box<mail::Pending>),
    Complete(Value),
    Search {
        plan: Box<PendingSearch>,
        warning: Option<Value>,
    },
}

pub(super) async fn dispatch(
    pool: &sqlx::PgPool,
    sources: &Sources,
    tx: &mut Transaction<'_, Postgres>,
    principal: &Principal,
    params: &Value,
    encryption: Option<&Encryption>,
) -> Result<Dispatch, ApiError> {
    if params["name"] == caps::search::SEARCH_WEB.name {
        return Box::pin(search::prepare(tx, principal, params)).await;
    }
    if params["name"] == caps::console::STATUS.name {
        if !call_arguments(params, &console_definition()["inputSchema"]).is_some_and(|args| args.is_empty()) {
            return Ok(Dispatch::Complete(invalid_call(&console_definition()["inputSchema"], params)));
        }
        return Ok(match Box::pin(console_probe(tx, principal, encryption)).await? {
            Some(probe) => Dispatch::ConsoleStatus(Box::new(probe)),
            None => Dispatch::Complete(tool_error(NOT_AVAILABLE)),
        });
    }
    #[cfg(target_os="linux")]
    if principal.internal_driver && !principal.managed && principal.task.is_none()
        && let Some(op)=crate::app::multimedia::analysis::Read::ALL.into_iter().find(|op|params["name"]==op.tool().name)
    {
        let Some(arguments)=call_arguments(params, &op.schema()) else{return Ok(Dispatch::Complete(invalid_call(&op.schema(), params)))};
        return match Box::pin(crate::app::multimedia::analysis::Plan::prepare(
            tx,principal.agent_id,op,Value::Object(arguments),encryption,principal.french
        )).await{
            Ok(plan)=>Ok(Dispatch::MediaAnalysis(Box::new(plan))),
            Err(InferenceError::Storage)=>Err(ApiError::internal()),
            Err(InferenceError::InvalidRequest(_))=>Ok(Dispatch::Complete(invalid_call(&op.schema(), params))),
            Err(_)=>Ok(Dispatch::Complete(tool_error(NOT_AVAILABLE))),
        };
    }
    if params["name"] == caps::WORK_RUN.name {
        return delegation::call(pool, tx, principal, params, encryption)
            .await
            .map(Dispatch::Complete);
    }
    if principal.internal_driver
        && let Some(tool) = PROJECT.iter().find(|t| params["name"] == t.name)
    {
        let schema = &project::definition(tool)["inputSchema"];
        let Some(arguments) = call_arguments(params, schema) else {
            return Ok(Dispatch::Complete(invalid_call(schema, params)));
        };
        let response = match project::call(
            tx,
            encryption,
            principal.agent_id,
            tool,
            Value::Object(arguments),
            None,
            None,
        )
        .await
        {
            Ok(payload) => wrap_result(payload, false, None),
            Err(error) if error.status().as_u16() == 422 => invalid_call(schema, params),
            Err(error) if error.status().as_u16() == 409 => {
                tool_error("Conflict with current task state")
            }
            Err(error) if error.status().is_client_error() => tool_error(NOT_AVAILABLE),
            Err(error) => return Err(error),
        };
        return Ok(Dispatch::Complete(response));
    }
    let Some(entry) = params["name"].as_str().and_then(|name| REGISTRY.get(name)) else {
        return Ok(Dispatch::Complete(tool_error(NOT_AVAILABLE)));
    };
    let tool = entry.tool;
    if let Tool::Mail(op) = tool {
        return Box::pin(mail::prepare(tx, encryption, principal, params, op)).await;
    }
    #[cfg(target_os = "linux")]
    if matches!(tool, Tool::DocumentRead(caps::DocumentRead::Search))
        && principal.internal_driver && !principal.managed && principal.task.is_none()
        && params["arguments"]["mode"]=="semantic"
        && (params["arguments"]["uri"]=="memory://" ||
            params["arguments"]["uri"].as_str().and_then(crate::app::file_share::managed::source_id).is_some())
    {
        return Box::pin(file_search::prepare(tx,principal,params,encryption)).await;
    }
    if matches!(tool, Tool::AgentReference(caps::AgentReference::Options))
        && params["arguments"]["category"] == "voices"
        && principal.internal_driver
    {
        return voices::prepare(tx, principal, params).await;
    }

    if matches!(tool, Tool::Documentation(Operation::ReadSource) | Tool::NavigateDocumentation(documentation_navigation::Tool::Info))
        && let Some(mut args) = call_arguments(params, tool.schema())
        && crate::app::file_share::archive_read::handles(&args)
    {
        let warning = remove_extra_arguments(&mut args, tool.schema(), tool.name());
        return Ok(match attachment_plan(tx, principal, tool.name(), &args).await? {
            Some((accounts, plan)) => Dispatch::Attachment(accounts, Box::new(plan), args, warning),
            None => Dispatch::Complete(tool_error(NOT_AVAILABLE)),
        });
    }
    let files = matches!(
        tool,
        Tool::Documentation(Operation::ReadSource) | Tool::NavigateDocumentation(_)
    );
    let private = principal.internal_driver && !principal.managed && principal.task.is_none();
    let uri = params["arguments"]["uri"].as_str().unwrap_or_default();
    let memory = private && uri.starts_with("memory://");
    let managed_file = cfg!(target_os = "linux") && uri.starts_with("file://");
    if files && managed_file && !private {
        return Ok(Dispatch::Complete(tool_error(NOT_AVAILABLE)));
    }
    if files
        && (principal.task.is_some() || principal.internal_driver)
        && (memory || managed_file || uri.starts_with("document://") || uri.starts_with("data://"))
    {
        if tool.authorize(tx, principal).await?.is_none() {
            return Ok(Dispatch::Complete(tool_error(NOT_AVAILABLE)));
        }
        let schema = tool.schema();
        let Some(arguments) = call_arguments(params, schema) else {
            return Ok(Dispatch::Complete(invalid_call(schema, params)));
        };
        let (work, requester) = match principal.task {
            Some((id, requester)) => (Some(id), requester),
            None => {
                let owner = crate::app::agent::lock_active_internal_manager(tx, principal.agent_id)
                    .await?
                    .ok_or_else(ApiError::internal)?;
                (None, owner)
            }
        };
        let response = if managed_file {
            #[cfg(target_os = "linux")]
            {
                Box::pin(crate::app::file_share::managed::read(
                    tx, principal.agent_id, Some(requester), tool.name(), arguments,
                )).await
            }
            #[cfg(not(target_os = "linux"))]
            { Err(InferenceError::Forbidden) }
        } else if memory {
            Box::pin(crate::app::memory::read_file(tx, requester, principal.agent_id, work,
                tool.name(), Value::Object(arguments), true)).await
        } else {
            crate::app::document::work_files::read(
                tx,
                requester,
                principal.agent_id,
                work,
                tool.name(),
                Value::Object(arguments),
                true,
            )
            .await
        };
        let result = match response {
            Ok(data) => wrap_result(Value::String(data.to_string()), false, None),
            Err(InferenceError::Forbidden) => tool_error(NOT_AVAILABLE),
            Err(InferenceError::InvalidRequest(_)) => invalid_call(schema, params),
            Err(_) => return Err(ApiError::internal()),
        };
        return Ok(Dispatch::Complete(result));
    }
    if files
        && params["arguments"]["uri"]
            .as_str()
            .is_some_and(super::file_directory::handles)
    {
        // Managed runs use dedicated tools scoped to the current run.
        if principal.managed && params["arguments"]["uri"].as_str()
            .is_some_and(super::file_directory::requires_agent_scope)
        {
            return Ok(Dispatch::Complete(tool_error(NOT_AVAILABLE)));
        }
        if tool.authorize(tx, principal).await?.is_none() {
            return Ok(Dispatch::Complete(tool_error(NOT_AVAILABLE)));
        }
        let schema = tool.schema();
        let Some(mut arguments) = call_arguments(params, schema) else {
            return Ok(Dispatch::Complete(invalid_call(schema, params)));
        };
        let warning = remove_extra_arguments(&mut arguments, schema, tool.name());
        let result = match super::file_directory::read(
            tx,
            principal.agent_id,
            tool.name(),
            arguments,
            None,
            &mut None,
        )
        .await
        {
            Ok(data) => wrap_result(Value::String(data.to_string()), false, warning),
            Err(InferenceError::Forbidden) => tool_error(NOT_AVAILABLE),
            Err(InferenceError::InvalidRequest(_)) => invalid_call(schema, params),
            Err(_) => return Err(ApiError::internal()),
        };
        return Ok(Dispatch::Complete(result));
    }
    if let Tool::Documentation(operation) = tool {
        if !principal.internal_driver && !(principal.task.is_some() && tool.personal_read()) {
            return Ok(Dispatch::Complete(tool_error(NOT_AVAILABLE)));
        }
        let schema = operation.schema();
        let permit = match operation.admit(tx, principal.agent_id).await {
            Ok(permit) => permit,
            Err(error) => return documentation_error(error, &schema, params).map(Dispatch::Complete),
        };
        let Some(mut arguments) = call_arguments(params, &schema) else {
            return Ok(Dispatch::Complete(invalid_call(&schema, params)));
        };
        let warning = remove_extra_arguments(&mut arguments, &schema, operation.name());
        return match permit.read(sources, arguments).await {
            Ok(ReadOutcome::Complete(payload)) => Ok(Dispatch::Complete(wrap_result(
                Value::String(payload),
                false,
                warning,
            ))),
            Ok(ReadOutcome::Search(plan)) => Ok(Dispatch::Search { plan, warning }),
            Err(error) => documentation_error(error, &schema, params).map(Dispatch::Complete),
        };
    }
    // A resumed approval must use its recorded request. Otherwise pass the
    // live permit directly to execution without admitting the same call twice.
    let reservable = may_reserve(tool.name());
    let resume = reservable && params["_meta"].get("galaris.authorization/v1").is_some();
    let binding = if resume { None } else { tool.authorize(tx, principal).await? };
    let Some(binding) = binding else {
        if reservable && let Some(key) = encryption
            && approval::offered(tx, principal, tool, Some(key), None).await?
        {
            return match approval::call(tx, principal, tool, params, key).await {
                Ok(reply) => Ok(reply),
                Err(InferenceError::InvalidRequest(_)) => {
                    Ok(Dispatch::Complete(invalid_call(tool.schema(), params)))
                }
                Err(InferenceError::Storage) => Err(ApiError::internal()),
                Err(_) => Ok(Dispatch::Complete(tool_error(NOT_AVAILABLE))),
            };
        }
        return Ok(Dispatch::Complete(tool_error(NOT_AVAILABLE)));
    };
    call_ordinary(tool, binding, sources, tx, principal, params, encryption)
        .await
        .map(Dispatch::Complete)
}

async fn call_ordinary(
    tool: Tool,
    binding: Authorized,
    sources: &Sources,
    tx: &mut Transaction<'_, Postgres>,
    principal: &Principal,
    params: &Value,
    encryption: Option<&Encryption>,
) -> Result<Value, ApiError> {
    let schema = tool.schema();
    let Some(mut arguments) = call_arguments(params, schema) else {
        return Ok(invalid_call(schema, params));
    };
    // Unknown options may change the intended recipient, precondition or
    // action. The legacy warning is only appropriate for a read.
    let warning = if tool.template()["annotations"]["readOnlyHint"] == true {
        remove_extra_arguments(&mut arguments, schema, tool.name())
    } else if unknown_fields(schema, &arguments) {
        return Ok(invalid_call(schema, params));
    } else {
        None
    };
    let (payload, is_error) = match binding {
        Authorized::WorkEffect(permit) => {
            let Some(key) = encryption else {
                return Ok(tool_error(NOT_AVAILABLE));
            };
            let operation = if let Some(intent) = params["_meta"].get("galaris.execution/v1") {
                let Some(id) = intent["operation_id"]
                    .as_str()
                    .and_then(|v| uuid::Uuid::parse_str(v).ok())
                    .filter(|v| !v.is_nil())
                else {
                    return Ok(invalid_call(schema, params));
                };
                Some(id)
            } else {
                None
            };
            match permit.apply(tx, key, operation, arguments).await {
                Ok(value) => (value, false),
                Err(InferenceError::InvalidRequest(_)) => return Ok(invalid_call(schema, params)),
                Err(InferenceError::Forbidden | InferenceError::Unavailable(_)) => {
                    return Ok(tool_error(NOT_AVAILABLE));
                }
                Err(_) => return Err(ApiError::internal()),
            }
        }
        Authorized::WorkGet(task) => {
            let Some(uri) = arguments.get("work_id").and_then(Value::as_str) else {
                return Ok(invalid_call(schema, params));
            };
            match crate::app::work::progress::read_external(tx, principal.agent_id, task, uri).await
            {
                Ok(value) => (value, false),
                Err(InferenceError::InvalidRequest(_)) => return Ok(invalid_call(schema, params)),
                Err(InferenceError::Forbidden | InferenceError::Unavailable(_)) => {
                    return Ok(tool_error(NOT_AVAILABLE));
                }
                Err(_) => return Err(ApiError::internal()),
            }
        }
        Authorized::Inspect(op, grant) => {
            match grant.read(tx, op, Value::Object(arguments)).await {
                Ok(data) if op.structured() => (
                    serde_json::from_str(&data).map_err(|_| ApiError::internal())?,
                    false,
                ),
                Ok(data) => (Value::String(data), false),
                Err(InferenceError::InvalidRequest(_)) => return Ok(invalid_call(schema, params)),
                Err(InferenceError::Forbidden | InferenceError::Unavailable(_)) => {
                    return Ok(tool_error(NOT_AVAILABLE));
                }
                Err(_) => return Err(ApiError::internal()),
            }
        }
        Authorized::Skill(permit) => match permit.call_external(
            tx, Value::Object(arguments), principal.internal_driver && !principal.managed,
        ).await {
            Ok(data) => (
                if data.is_string() {
                    data
                } else {
                    Value::String(data.to_string())
                },
                false,
            ),
            Err(InferenceError::InvalidRequest(_)) => return Ok(invalid_call(schema, params)),
            Err(InferenceError::Forbidden | InferenceError::Unavailable(_)) => {
                return Ok(tool_error(NOT_AVAILABLE));
            }
            Err(_) => return Err(ApiError::internal()),
        },
        Authorized::AgentReference(permit) => {
            match permit.read(tx, arguments, encryption.is_some()).await {
                Ok(data) => (data, false),
                Err(InferenceError::InvalidRequest(_)) => return Ok(invalid_call(schema, params)),
                Err(InferenceError::Forbidden | InferenceError::Unavailable(_)) => {
                    return Ok(tool_error(NOT_AVAILABLE));
                }
                Err(_) => return Err(ApiError::internal()),
            }
        }
        Authorized::DocumentRead(permit) => match permit.read(tx, &arguments).await {
            Ok(value) => (Value::String(value), false),
            Err(InferenceError::InvalidRequest(_)) => return Ok(invalid_call(schema, params)),
            Err(InferenceError::Forbidden | InferenceError::Unavailable(_)) => {
                return Ok(tool_error(NOT_AVAILABLE));
            }
            Err(_) => return Err(ApiError::internal()),
        },
        Authorized::Analysis(permit) => match permit.read(tx, &arguments).await {
            Ok(value) => (value, false),
            Err(InferenceError::InvalidRequest(_)) => return Ok(invalid_call(schema, params)),
            Err(InferenceError::Forbidden | InferenceError::Unavailable(_)) => {
                return Ok(tool_error(NOT_AVAILABLE));
            }
            Err(_) => return Err(ApiError::internal()),
        },
        #[cfg(target_os="linux")]
        Authorized::Pdf=>match Box::pin(crate::app::file_share::pdf::convert(tx,principal.agent_id,None,&arguments,None)).await{
            Ok(value)=>(value,false),
            Err(InferenceError::InvalidRequest(_))=>return Ok(invalid_call(schema, params)),
            Err(InferenceError::Forbidden | InferenceError::Unavailable(_))=>return Ok(tool_error(NOT_AVAILABLE)),
            Err(_)=>return Err(ApiError::internal()),
        },
        Authorized::AgentGet => {
            let Some(id) = arguments
                .get("agent_id")
                .and_then(Value::as_i64)
                .and_then(|v| i32::try_from(v).ok())
            else {
                return Ok(invalid_call(schema, params));
            };
            match crate::app::agent::directory::profile::read(tx, id, principal.french).await {
                Ok(Some(profile)) => (Value::String(profile.to_string()), false),
                Ok(None) => (
                    Value::String(if principal.french {
                        format!("Aucun agent avec l’identifiant {id}.")
                    } else {
                        format!("No agent found with ID {id}.")
                    }),
                    true,
                ),
                Err(InferenceError::Forbidden) => return Ok(tool_error(NOT_AVAILABLE)),
                Err(_) => return Err(ApiError::internal()),
            }
        }
        Authorized::Directory(read, binding) => {
            if !read.valid_arguments(&Value::Object(arguments.clone())) {
                return Ok(invalid_call(schema, params));
            }
            let outcome = binding
                .read(tx, read, arguments)
                .await
                .map_err(|_| ApiError::internal())?;
            (
                Value::String(outcome.content().to_owned()),
                !outcome.succeeded(),
            )
        }
        Authorized::Contact(permit) => match Box::pin(permit.call_with_key(tx, arguments, encryption)).await {
            Ok(object) => (object, false),
            Err(contact::ReadError::InvalidArguments) => return Ok(invalid_call(schema, params)),
            Err(contact::ReadError::OutsideScope) => {
                return Ok(tool_error("Resource not found in the administration scope"));
            }
            Err(contact::ReadError::NotFound) => return Ok(tool_error("Contact not found.")),
            Err(contact::ReadError::Conflict) => {
                return Ok(tool_error("This email already belongs to a contact."));
            }
            Err(contact::ReadError::BookConflict) => return Ok(tool_error(contact::BOOK_CONFLICT)),
            Err(contact::ReadError::ProviderUnavailable) => return Ok(tool_error(contact::PROVIDER_UNAVAILABLE)),
            Err(contact::ReadError::Unconfirmed) => return Ok(tool_error(contact::UNCONFIRMED)),
            Err(contact::ReadError::Operation) => return Err(ApiError::internal()),
        },
        Authorized::Process(op) => {
            match crate::app::process::mcp::read(tx, principal.agent_id, op, &arguments, None).await {
                Ok(v) if op.array() => return Ok(with_warning(approval_result(v), warning)),
                Ok(v) => (v, false),
                Err(InferenceError::InvalidRequest(_)) => return Ok(invalid_call(schema, params)),
                Err(InferenceError::Forbidden) => return Ok(tool_error(NOT_AVAILABLE)),
                Err(_) => return Err(ApiError::internal()),
            }
        }
        Authorized::Topic(op) => {
            match crate::app::topic::tools::execute(
                tx,
                principal.agent_id,
                op,
                Value::Object(arguments),
            )
            .await
            {
                Ok(v) => (v, false),
                Err(InferenceError::InvalidRequest(_)) => return Ok(invalid_call(schema, params)),
                Err(InferenceError::Forbidden | InferenceError::Unavailable(_)) => {
                    return Ok(tool_error(NOT_AVAILABLE));
                }
                Err(_) => return Err(ApiError::internal()),
            }
        }
        Authorized::Lab(op) => {
            match crate::app::lab::mcp::read(tx, principal.agent_id, op, &arguments).await {
                Ok(v) => (v, false),
                Err(InferenceError::InvalidRequest(_)) => return Ok(invalid_call(schema, params)),
                Err(InferenceError::Forbidden) => return Ok(tool_error(NOT_AVAILABLE)),
                Err(_) => return Err(ApiError::internal()),
            }
        }
        Authorized::Mail => return Ok(tool_error(NOT_AVAILABLE)),
        Authorized::Upcoming(contact) => {
            let Some(key) = encryption else {
                return Ok(tool_error(NOT_AVAILABLE));
            };
            match Box::pin(crate::app::memory::upcoming::call(
                tx, key, principal.agent_id, contact, Value::Object(arguments), None,
            )).await {
                Ok(v) => (v, false),
                Err(InferenceError::InvalidRequest(_)) => return Ok(invalid_call(schema, params)),
                Err(InferenceError::Forbidden | InferenceError::Unavailable(_)) => {
                    return Ok(tool_error(NOT_AVAILABLE));
                }
                Err(_) => return Err(ApiError::internal()),
            }
        }
        Authorized::Calendar(permit) => {
            let Some(key) = encryption else {
                return Ok(tool_error(NOT_AVAILABLE));
            };
            match Box::pin(permit.call(tx, Value::Object(arguments), key, uuid::Uuid::new_v4())).await {
                Ok(v) if v.is_array() => return Ok(with_warning(approval_result(v), warning)),
                Ok(v) => (v, false),
                Err(InferenceError::InvalidRequest(_)) => return Ok(invalid_call(schema, params)),
                Err(InferenceError::Unavailable(crate::app::calendar::mcp::INCOMPLETE)) => {
                    return Ok(tool_error(crate::app::calendar::mcp::INCOMPLETE));
                }
                Err(InferenceError::Forbidden | InferenceError::Unavailable(_)) => {
                    return Ok(tool_error(NOT_AVAILABLE));
                }
                Err(_) => return Err(ApiError::internal()),
            }
        }
        Authorized::AdminRead(permit) => {
            let Some(key) = encryption else {
                return Ok(tool_error(NOT_AVAILABLE));
            };
            match permit
                .read(tx, Value::Object(arguments), key, describe)
                .await
            {
                Ok(data) => (Value::String(data), false),
                Err(InferenceError::InvalidRequest(_) | InferenceError::Forbidden) => {
                    return Ok(tool_error(NOT_AVAILABLE));
                }
                Err(_) => return Err(ApiError::internal()),
            }
        }
        Authorized::ServiceList(permit) => match permit.read(tx, arguments).await {
            Ok(page) => (Value::String(page), false),
            Err(service_catalogue::ReadError::InvalidArguments) => {
                return Ok(invalid_call(schema, params));
            }
            Err(service_catalogue::ReadError::Storage) => return Err(ApiError::internal()),
        },
        Authorized::ServiceGet(permit) => {
            let Some(encryption) = encryption else {
                return Ok(tool_error(NOT_AVAILABLE));
            };
            match permit.read(tx, arguments, encryption).await {
                Ok(detail) => (Value::String(detail), false),
                Err(service_detail::ReadError::InvalidArguments) => {
                    return Ok(invalid_call(schema, params));
                }
                Err(service_detail::ReadError::NotFound) => {
                    return Ok(tool_error("Service not found."));
                }
                Err(service_detail::ReadError::Storage) => return Err(ApiError::internal()),
            }
        }
        Authorized::ServiceConnectionList(permit) => match permit.read(tx, arguments).await {
            Ok(page) => (Value::String(page), false),
            Err(delegated_connections::ReadError::InvalidArguments) => {
                return Ok(invalid_call(schema, params));
            }
            Err(delegated_connections::ReadError::OutsideScope) => {
                return Ok(tool_error("Agent not found in the management scope."));
            }
            Err(delegated_connections::ReadError::NotFound) => {
                return Ok(tool_error("Service not found."));
            }
            Err(delegated_connections::ReadError::Storage) => return Err(ApiError::internal()),
        },
        Authorized::Documentation => unreachable!("Documentation uses the typed dispatch"),
        Authorized::NavigateDocumentation(permit) => {
            let result = match permit.prepare(arguments) {
                Ok(request) => {
                    let corpus = if request.needs_corpus() {
                        let Ok(corpus) = sources.corpus().await else {
                            return Ok(tool_error("The packaged documentation is unavailable"));
                        };
                        Some(corpus)
                    } else {
                        None
                    };
                    request.execute(corpus, !principal.managed)
                }
                Err(error) => Err(error),
            };
            match result {
                Ok(page) => (Value::String(page), false),
                Err(NavigationError::InvalidArguments) => return Ok(invalid_call(schema, params)),
                Err(NavigationError::CollectionRequired) => {
                    return Ok(tool_error(
                        "file_list requires a documentation collection URI.",
                    ));
                }
                Err(NavigationError::Denied) => {
                    return Ok(tool_error(
                        "An active Galaris connection with documentation_catalog enabled is required.",
                    ));
                }
                Err(NavigationError::NotFound) => {
                    return Ok(tool_error(
                        "Documentation source or collection not found in the current corpus.",
                    ));
                }
                Err(NavigationError::InvalidCursor) => {
                    return Ok(tool_error(
                        "Documentation changed or cursor is invalid; list the collection again.",
                    ));
                }
                Err(NavigationError::Operation) => return Err(ApiError::internal()),
            }
        }
    };
    Ok(wrap_result(payload, is_error, warning))
}

fn call_arguments(params: &Value, schema: &Value) -> Option<Map<String, Value>> {
    match params.get("arguments") {
        Some(Value::Object(arguments)) => {
            let mut input = arguments.clone();
            super::arguments::normalize(schema, &mut input);
            Some(input)
        }
        None => Some(Map::new()),
        _ => None,
    }
}

pub(super) async fn finish_documentation_search(
    search: EmbeddedSearch,
    tx: &mut Transaction<'_, Postgres>,
    principal: &Principal,
    warning: Option<Value>,
) -> Result<Value, ApiError> {
    if !principal.internal_driver {
        return Ok(tool_error(NOT_AVAILABLE));
    }
    match search.finish(tx, principal.agent_id).await {
        Ok(payload) => Ok(wrap_result(Value::String(payload), false, warning)),
        Err(error) => documentation_error(error, &Operation::Search.schema(), &Value::Null),
    }
}

fn documentation_error(error: documentation::Error, schema: &Value, params: &Value) -> Result<Value, ApiError> {
    use documentation::Error;
    Ok(match error {
        Error::Denied => tool_error(NOT_AVAILABLE),
        Error::InvalidArguments => invalid_call(schema, params),
        Error::Unavailable => tool_error("The packaged documentation is unavailable"),
        Error::Collection => {
            tool_error("Choose a documentation source URI from file_list or documentation_search.")
        }
        Error::NotFound => tool_error("Documentation source not found in the current corpus."),
        Error::Operation => return Err(ApiError::internal()),
    })
}

/// FastMCP places a list-valued tool result under a result property.
pub(super) fn approval_result(payload: Value) -> Value {
    if payload.is_array() {
        json!({"content":[{"type":"text","text":payload.to_string()}],"structuredContent":{"result":payload},"isError":false,"_meta":{"fastmcp":{"wrap_result":true}}})
    } else {
        wrap_result(payload, false, None)
    }
}

pub(super) fn wrap_result(payload: Value, is_error: bool, warning: Option<Value>) -> Value {
    let result = if let Value::String(text) = payload {
        json!({
            "content": [{"type": "text", "text": text}],
            "structuredContent": {"result": text}, "isError": is_error,
            "_meta": {"fastmcp": {"wrap_result": true}}
        })
    } else {
        json!({
            "content": [{"type": "text", "text": payload.to_string()}],
            "structuredContent": payload, "isError": is_error
        })
    };
    with_warning(result, warning)
}

fn with_warning(mut result: Value, warning: Option<Value>) -> Value {
    if let Some(warning) = warning {
        if let Some(content) = result["content"].as_array_mut() {
            content.push(json!({"type": "text", "text": warning.to_string()}));
        }
        result["_meta"][ARGUMENT_WARNING] = warning;
    }
    result
}

fn closed_fields(schema: &Value) -> Option<&Map<String, Value>> {
    if schema["additionalProperties"] != false
        || [
            "$ref",
            "allOf",
            "anyOf",
            "oneOf",
            "if",
            "then",
            "else",
            "patternProperties",
        ]
        .iter()
        .any(|key| schema.get(key).is_some())
    {
        return None;
    }
    schema["properties"].as_object()
}

fn remove_extra_arguments(
    arguments: &mut Map<String, Value>,
    schema: &Value,
    tool: &str,
) -> Option<Value> {
    let properties = closed_fields(schema)?;
    let mut ignored = Vec::new();
    arguments.retain(|key, _| {
        if properties.contains_key(key) {
            true
        } else {
            ignored.push(key.to_owned());
            false
        }
    });
    if ignored.is_empty() {
        return None;
    }
    ignored.sort_unstable();
    let (available, required) = parameter_advice(schema);
    Some(json!({
        "schema": ARGUMENT_WARNING, "status": "warning", "tool_name": tool,
        "ignored_parameters": ignored, "available_parameters": available, "required_parameters": required,
        "instruction": "Unknown parameters were ignored. Use the available parameters for future calls."
    }))
}

fn parameter_advice(schema: &Value) -> (Vec<&String>, Vec<Value>) {
    let mut available = schema["properties"]
        .as_object()
        .into_iter()
        .flat_map(|properties| properties.keys())
        .collect::<Vec<_>>();
    available.sort_unstable();
    (
        available,
        schema["required"].as_array().cloned().unwrap_or_default(),
    )
}

pub(super) fn reserved(name: &str) -> bool {
    #[cfg(target_os = "linux")]
    if crate::app::multimedia::analysis::Read::ALL
        .into_iter()
        .any(|op| op.tool().name == name)
    {
        return true;
    }
    name == caps::WORK_RUN.name
        || name == caps::SERVICES_LIST.name
        || name == caps::console::STATUS.name
        || caps::console::Operation::from_name(name).is_some()
        || name == caps::search::SEARCH_WEB.name
        || REGISTRY.contains_key(name)
        || PROJECT.iter().any(|tool| tool.name == name)
}
pub(super) fn tool_error(message: &'static str) -> Value {
    json!({"content": [{"type": "text", "text": message}], "isError": true})
}

fn invalid_call(schema: &Value, params: &Value) -> Value {
    let (available, required) = parameter_advice(schema);
    let name = params["name"].as_str().filter(|name| reserved(name));
    let instruction = match call_arguments(params, schema) {
        Some(args) if !params.is_null() => super::arguments::issue(schema, &args)
            .or_else(|| name.map(|name| super::arguments::argument_hint(name, &args)))
            .unwrap_or_else(|| "Check the required parameters and use exact references from an authorized listing.".into()),
        Some(_) => "Check the query and use the exact source reference from the documentation catalogue.".into(),
        None => "Supply arguments as a JSON object.".into(),
    };
    let advice = json!({
        "message": "Invalid tool arguments.",
        "instruction": instruction,
        "available_parameters": available,
        "required_parameters": required
    });
    json!({"content": [{"type": "text", "text": advice.to_string()}], "isError": true})
}

#[test]
fn registered_tool_definitions_are_unique_and_have_usable_input_schemas() {
    use std::collections::BTreeSet;
    let file_read = Tool::Documentation(Operation::ReadSource);
    let mut scoped = file_read.definition();
    scoped["description"] = json!("Synthetic private scope");
    scoped["inputSchema"]["properties"] = json!({});
    let other = describe(file_read.name()).unwrap();
    assert_ne!(other["description"], scoped["description"]);
    assert_ne!(other["inputSchema"], scoped["inputSchema"]);
    let mut public = BTreeSet::new();
    let definitions = Tool::registered().map(Tool::definition)
        .chain([delegation::definition(), inventory::definition()])
        .chain([console_definition(), search_definition()])
        .chain(PROJECT.iter().map(project::definition));
    #[cfg(target_os = "linux")]
    let definitions = definitions.chain(
        crate::app::multimedia::analysis::Read::ALL.into_iter().map(|op| op.definition())
    );
    for definition in definitions {
        let name=definition["name"].as_str().expect("MCP name");
        assert!(public.insert(name.to_owned()),"Duplicate MCP definition for {name}");
        assert!(reserved(name), "External discovery must not shadow {name}");
        let schema=&definition["inputSchema"];
        assert_eq!(schema["type"],"object","Invalid schema for {name}");
        super::arguments::assert_contract(name, schema);
        jsonschema::validator_for(schema).unwrap_or_else(|e|panic!("Invalid {name} schema: {e}"));
    }
    let native=super::native::registered_names();
    // Only catalogue names, never a user's tool set, arguments or receipts.
    println!("MCP public registrations {}",json!(public));
    println!("MCP native registrations {}",json!(native));
}
