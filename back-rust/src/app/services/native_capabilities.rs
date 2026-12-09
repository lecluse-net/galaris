//! Native approval declarations shared by configuration and scheduled execution.

use sqlx::{PgConnection, Postgres, Transaction};

use super::builtin_documentation::{FILE_SHARING, GALARIS};
use crate::app::{
    agent::contracts::InferenceError,
    connection::capabilities::{self, Capability, Kind, State},
    connection::runtime::MANAGEMENT_SCOPE,
    harnesses::configuration::{ReadError, load_for_execution},
};

#[cfg(test)]
mod tests;

pub(crate) struct Tool {
    pub(crate) name: &'static str,
    pub(crate) description: &'static str,
    default: State,
    pub(crate) conversation: bool,
}

impl Tool {
    pub(crate) fn capability(&self) -> Capability<'static> {
        Capability {
            name: self.name,
            kind: Kind::Tool,
            default: self.default,
            native: true,
        }
    }
}

pub(crate) const PROCESS_START: Tool = action(
    "process_start",
    "Start a business process assigned to the current agent.",
    false,
);
pub(crate) const TEAM_LIST: Tool = read(
    "team_list",
    "Discover shared teams, including empty teams, with IDs, name and description previews, and counts of active humans and non-deleted agents. Search matches a literal case-insensitive substring. Follow next_offset until null, preserving the search.",
);
pub(crate) const AGENT_LIST: Tool = read(
    "agent_list",
    "List Galaris agents in compact JSON pages with ID, profile URI, photo avatar_uri (null if absent), code, name and job title. Optionally filter by team_id or exact team_name (case-insensitive); both filters intersect. Follow next_offset until null, preserving the same team filters. A page may contain fewer than limit entries to stay bounded.",
);
pub(crate) const FILE_READ: Tool = read(
    "file_read",
    "Read an exact packaged Galaris documentation source with bounded character offsets. Requires documentation_catalog too.",
);
pub(crate) const FILE_INFO: Tool = read(
    "file_info",
    "Read metadata for the supported Galaris root, documentation collection, or exact packaged documentation source. Documentation requires the catalogue grant.",
);
pub(crate) const FILE_LIST: Tool = read(
    "file_list",
    "Browse the supported Galaris root or a packaged documentation collection. Follow next_cursor to continue on the same corpus revision.",
);

#[derive(Clone, Copy)]
pub(crate) enum DocumentationFileNavigation {
    Info,
    List,
}

impl DocumentationFileNavigation {
    pub(crate) const fn declaration(self) -> &'static Tool {
        match self {
            Self::Info => &FILE_INFO,
            Self::List => &FILE_LIST,
        }
    }
}
pub(crate) const SERVICE_LIST: Tool = read(
    "service_list",
    "List the administrative Service catalogue with code, label, and integrated/system flags. Filter by kind or configured capability. Requires explicit Services delegation; it does not return settings, credentials or other agents' connections.",
);
pub(crate) const SERVICE_GET: Tool = Tool {
    name: "service_get",
    description: "Read one exact Service code, including redacted settings, administration action hints and its current version. Never returns connection settings or credential values.",
    default: State::Enabled,
    conversation: false,
};
pub(crate) const SERVICE_CONNECTION_LIST: Tool = read(
    "service_connection_list",
    "List active and inactive connections within your delegated Services scope, with exact Service code and agent ID. Filter by service_code, agent_id or active. Returns account identity only, never connection settings or secrets.",
);
const AGENT: &[Tool] = &[TEAM_LIST, AGENT_LIST];
const CONTACT: &[Tool] = &[
    read(
        "contact_list",
        "List or search Contacts by name or coordinates within your delegated Contact scope. Optionally filter by owner_agent_id. Returns the owning agent, canonical contact UUIDs, identities, phone numbers and postal addresses. Use contact_get before editing a contact.",
    ),
    read(
        "contact_get",
        "Read one Contact in your delegated scope by exact canonical UUID, including its owner, name, identities and coordinates.",
    ),
];

#[derive(Clone, Copy)]
pub(crate) enum ContactTool {
    List,
    Get,
}

impl ContactTool {
    pub(crate) const fn declaration(self) -> &'static Tool {
        match self {
            Self::List => &CONTACT[0],
            Self::Get => &CONTACT[1],
        }
    }
}

pub(crate) enum ContactDelegation {
    Personal,
    Team,
    All,
}

const DOCUMENTATION: &[Tool] = &[
    read(
        "documentation_catalog",
        "Discover the official Galaris documentation shipped with this installation: version, languages, domains and entrypoints. Use documentation_search for questions and file_read to verify sources.",
    ),
    read(
        "documentation_search",
        "Search official Galaris documentation and return source URIs, sections, excerpts and character offsets. Plans describe intent. Requires documentation_catalog too.",
    ),
];

#[derive(Clone, Copy)]
pub(crate) enum DocumentationTool {
    Catalogue,
    Search,
}

impl DocumentationTool {
    pub(crate) const fn declaration(self) -> &'static Tool {
        match self {
            Self::Catalogue => &DOCUMENTATION[0],
            Self::Search => &DOCUMENTATION[1],
        }
    }

    pub(crate) const fn name(self) -> &'static str {
        self.declaration().name
    }

    pub(crate) const fn description(self) -> &'static str {
        self.declaration().description
    }
}
pub(crate) const MULTIMEDIA_GET_RUN: Tool = action(
    "multimedia_get_run",
    "Read a media generation's progress and final file URIs using its run_id. Generation advances in the background.",
    false,
);

pub(crate) fn multimedia_get_run_schema() -> serde_json::Value {
    serde_json::json!({
        "type":"object",
        "properties":{"run_id":{"type":"string","format":"uuid"}},
        "required":["run_id"],
        "additionalProperties":false
    })
}

const CALENDAR: &[Tool] = &[
    read(
        "calendar_list",
        "List calendars in the selected connection and its delegated scope.",
    ),
    read(
        "calendar_events",
        "List bounded occurrences and report whether the local result is complete.",
    ),
    read(
        "calendar_is_available",
        "Check whether the requested window conflicts with calendar events.",
    ),
    read(
        "calendar_find_free_slots",
        "Find available intervals in a bounded window.",
    ),
    Tool {
        name: "calendar_create_event",
        description: "Create an event without sending invitations.",
        default: State::Enabled,
        conversation: true,
    },
    action(
        "calendar_update_event",
        "Update an event or recurrence scope at its current revision.",
        true,
    ),
    action(
        "calendar_delete_event",
        "Delete an event or cancel a recurrence scope at its current revision.",
        true,
    ),
    read(
        "calendar_event_get",
        "Read an event and its revision from the local replica.",
    ),
    read(
        "calendar_actions",
        "Read scheduled agent actions for an event.",
    ),
    action(
        "calendar_action_set",
        "Schedule or update an agent action for an event.",
        true,
    ),
];

const fn read(name: &'static str, description: &'static str) -> Tool {
    Tool {
        name,
        description,
        default: State::Enabled,
        conversation: true,
    }
}

const fn action(name: &'static str, description: &'static str, conversation: bool) -> Tool {
    Tool {
        name,
        description,
        default: State::Ask,
        conversation,
    }
}

// Administration shares the policy of the Python-owned Work tool without
// advertising execution of that tool from the Rust MCP runtime.
const WORK_RUN: Tool = Tool {
    name: "work_run",
    description: "Admit background work in Chat or delegate work within the caller's Work scope.",
    default: State::Enabled,
    conversation: true,
};

pub(crate) fn for_configuration(
    code: &str,
    calendar_configured: bool,
) -> impl Iterator<Item = &'static Tool> {
    for_service(code, calendar_configured).chain((code == "work").then_some(&WORK_RUN))
}

pub(crate) fn for_service(
    code: &str,
    calendar_configured: bool,
) -> impl Iterator<Item = &'static Tool> {
    (code == "process")
        .then_some(&PROCESS_START)
        .into_iter()
        .chain((code == "multimedia").then_some(&MULTIMEDIA_GET_RUN))
        .chain(
            (code == "calendar" || calendar_configured)
                .then_some(CALENDAR)
                .into_iter()
                .flatten(),
        )
        .chain((code == "agent").then_some(AGENT).into_iter().flatten())
        .chain((code == super::service_catalogue::CODE).then_some(&SERVICE_LIST))
        .chain((code == super::service_catalogue::CODE).then_some(&SERVICE_GET))
        .chain((code == super::service_catalogue::CODE).then_some(&SERVICE_CONNECTION_LIST))
        .chain((code == "contact").then_some(CONTACT).into_iter().flatten())
        .chain(
            (code == GALARIS)
                .then_some(DOCUMENTATION)
                .into_iter()
                .flatten(),
        )
        .chain((code == FILE_SHARING).then_some(&FILE_READ))
        .chain((code == FILE_SHARING).then_some(&FILE_INFO))
        .chain((code == FILE_SHARING).then_some(&FILE_LIST))
}

/// Bind exactly one active account. The parent's shared lock serializes with
/// Connection's policy writers, including insertion of a previously absent rule.
pub(super) async fn lock_native_account(
    db: &mut Transaction<'_, Postgres>,
    agent_id: i32,
    code: &str,
) -> Result<(i32, i32), InferenceError> {
    let service_id = sqlx::query_scalar("SELECT id FROM public.services WHERE code=$1 FOR SHARE")
        .bind(code)
        .fetch_optional(&mut **db)
        .await
        .map_err(|_| InferenceError::Storage)?
        .ok_or(InferenceError::Forbidden)?;
    let accounts: Vec<i32> = sqlx::query_scalar(
        "SELECT id FROM public.connections WHERE service_id=$1 AND agent_id=$2 AND active
         ORDER BY id LIMIT 2 FOR SHARE",
    )
    .bind(service_id)
    .bind(agent_id)
    .fetch_all(&mut **db)
    .await
    .map_err(|_| InferenceError::Storage)?;
    match accounts.as_slice() {
        [connection] => Ok((service_id, *connection)),
        _ => Err(InferenceError::Forbidden),
    }
}

pub(super) async fn policy<'a>(
    db: &mut Transaction<'_, Postgres>,
    service_id: i32,
    connection_id: i32,
    capability: Capability<'a>,
) -> Result<capabilities::Resolution<'a>, InferenceError> {
    capabilities::resolve(db, connection_id, service_id, capability)
        .await
        .map_err(|error| match error {
            capabilities::Error::Storage(_) => InferenceError::Storage,
            capabilities::Error::Invalid | capabilities::Error::Missing => {
                InferenceError::Forbidden
            }
        })
}

pub(super) async fn lock_active_manager(
    db: &mut Transaction<'_, Postgres>,
    agent_id: i32,
) -> Result<(), InferenceError> {
    sqlx::query_scalar::<_, bool>(
        "SELECT true FROM public.agents agent
         JOIN public.users manager ON manager.id = agent.user_id AND manager.is_active
         WHERE agent.id = $1 AND agent.deleted_at IS NULL
         FOR SHARE OF agent, manager",
    )
    .bind(agent_id)
    .fetch_optional(&mut **db)
    .await
    .map_err(|_| InferenceError::Storage)?
    .map(|_| ())
    .ok_or(InferenceError::Forbidden)
}

pub(crate) async fn lock_internal_execute(
    db: &mut Transaction<'_, Postgres>,
) -> Result<(), InferenceError> {
    // The native tool mount uses the internal execution policy independently
    // of the driver's permission to admit a model call.
    let runtime_policy = load_for_execution(db, "internal")
        .await
        .map_err(|error| match error {
            ReadError::Database(_) => InferenceError::Storage,
            ReadError::InvalidStoredPolicy => InferenceError::Forbidden,
        })?;
    if runtime_policy.disabled_capabilities.contains("execute") {
        return Err(InferenceError::Forbidden);
    }
    Ok(())
}

/// A tool policy allows an operation, not access to another address book.
/// Return the live connection-local delegation for Contact to enforce on each read.
pub(crate) async fn contact_read_delegation(
    db: &mut Transaction<'_, Postgres>,
    agent_id: i32,
    tool: ContactTool,
) -> Result<ContactDelegation, InferenceError> {
    lock_active_manager(db, agent_id).await?;
    lock_internal_execute(db).await?;
    let (service, connection) = lock_native_account(db, agent_id, "contact").await?;
    require_enabled(db, service, connection, tool.declaration()).await?;
    match local_management_scope(db, connection).await?.as_deref() {
        None | Some("personal") => Ok(ContactDelegation::Personal),
        Some("team") => Ok(ContactDelegation::Team),
        Some("all") => Ok(ContactDelegation::All),
        Some(_) => Err(InferenceError::Forbidden),
    }
}

/// Management delegation is connection-local. Globals are never an authority.
pub(super) async fn local_management_scope(
    db: &mut Transaction<'_, Postgres>,
    connection: i32,
) -> Result<Option<String>, InferenceError> {
    sqlx::query_scalar::<_, Option<String>>(
        "SELECT param_value FROM public.connection_params
         WHERE connection_id=$1 AND param_name=$2 FOR SHARE",
    )
    .bind(connection)
    .bind(MANAGEMENT_SCOPE)
    .fetch_optional(&mut **db)
    .await
    .map(Option::flatten)
    .map_err(|_| InferenceError::Storage)
}

/// Public native MCP has no action receipt to authorize an Ask. Recheck this
/// in the transaction serving the result, independently of prior discovery.
pub(crate) async fn documentation_access(
    db: &mut Transaction<'_, Postgres>,
    agent_id: i32,
    tool: DocumentationTool,
) -> Result<(), InferenceError> {
    lock_active_manager(db, agent_id).await?;
    lock_internal_execute(db).await?;
    require_documentation_policies(db, agent_id, tool).await
}

async fn require_documentation_policies(
    db: &mut Transaction<'_, Postgres>,
    agent_id: i32,
    tool: DocumentationTool,
) -> Result<(), InferenceError> {
    let (service, connection) = lock_native_account(db, agent_id, GALARIS).await?;
    let required = [
        Some(DocumentationTool::Catalogue),
        matches!(tool, DocumentationTool::Search).then_some(DocumentationTool::Search),
    ];
    for requirement in required.into_iter().flatten() {
        require_enabled(db, service, connection, requirement.declaration()).await?;
    }
    Ok(())
}

/// Maintenance can use the configured VECTOR model only if there is at least
/// one active account with the catalog enabled. This is not a consumer grant;
/// search and source reads continue to check their own live permissions.
pub(crate) async fn documentation_index_needed(
    db: &mut PgConnection,
) -> Result<bool, capabilities::Error> {
    capabilities::any_active_enabled(
        db,
        GALARIS,
        DocumentationTool::Catalogue.declaration().capability(),
    )
    .await
}

/// Document sources remain subject to both Services. A successful search or an
/// earlier source read grants neither permission on a subsequent request.
pub(crate) async fn documentation_file_read_access(
    db: &mut Transaction<'_, Postgres>,
    agent_id: i32,
) -> Result<(), InferenceError> {
    documentation_access(db, agent_id, DocumentationTool::Catalogue).await?;
    let (service, connection) = lock_native_account(db, agent_id, FILE_SHARING).await?;
    require_enabled(db, service, connection, &FILE_READ).await
}

/// Root navigation needs the exact File Share function even without access to
/// Documentation. Only a live Catalogue grant reveals the Documentation child
/// or admits calls on its URIs. Lock Galaris before File Share, as for file_read.
pub(crate) async fn documentation_file_navigation_access(
    db: &mut Transaction<'_, Postgres>,
    agent_id: i32,
    tool: DocumentationFileNavigation,
) -> Result<bool, InferenceError> {
    lock_active_manager(db, agent_id).await?;
    lock_internal_execute(db).await?;
    let catalogue =
        match require_documentation_policies(db, agent_id, DocumentationTool::Catalogue).await {
            Ok(()) => true,
            Err(InferenceError::Forbidden) => false,
            Err(error) => return Err(error),
        };
    let (service, connection) = lock_native_account(db, agent_id, FILE_SHARING).await?;
    require_enabled(db, service, connection, tool.declaration()).await?;
    Ok(catalogue)
}

pub(super) async fn require_enabled(
    db: &mut Transaction<'_, Postgres>,
    service: i32,
    connection: i32,
    tool: &Tool,
) -> Result<(), InferenceError> {
    let current = policy(db, service, connection, tool.capability()).await?;
    (current.effective_state == State::Enabled)
        .then_some(())
        .ok_or(InferenceError::Forbidden)
}
