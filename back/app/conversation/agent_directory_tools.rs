//! Service/Agent composition for the five Agent directory tools in text Chat.
//! The caller owns round admission and human dialogue/role checks. This port
//! neither admits a round nor claims generic or external MCP dispatch.

use std::{future::Future, pin::Pin};

pub use galaris_agent::conversation_directory::ReadFault;
use galaris_agent::conversation_directory::{self as directory, AgentTeamGrant, TeamDelegation};
use galaris_authorize::role_privileges::lock_effective_privilege;
use galaris_database::{Error, Postgres, Row, Transaction, query, query_scalar};
pub use galaris_services::conversation_catalog::LocalReadScope as Scope;
use galaris_services::conversation_catalog::{LocalRuntime, lock_local_runtime};
use galaris_services::function_policy::{Account, Source, State, committed};
use galaris_services::permission_catalog::{IntegratedTool, integrated_connection_tools};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[cfg(test)]
#[path = "agent_directory_tool_tests.rs"]
mod tests;

type Tx<'a> = Transaction<'a, Postgres>;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    AgentGet,
    AgentList,
    AgentTeamList,
    TeamList,
    TeamMembers,
}

impl Kind {
    const ALL: [Self; 5] = [
        Self::AgentGet,
        Self::AgentList,
        Self::AgentTeamList,
        Self::TeamList,
        Self::TeamMembers,
    ];

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.name() == name)
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::AgentGet => "agent_get",
            Self::AgentList => "agent_list",
            Self::AgentTeamList => "agent_team_list",
            Self::TeamList => "team_list",
            Self::TeamMembers => "team_members",
        }
    }

    /// Schema captured at the legacy MCPToolset model boundary. The model
    /// cannot supply Agent, Service, connection, role or room authority.
    pub fn input_schema(self) -> Value {
        let id = || json!({"type":"integer"});
        let nonnegative = || json!({"type":"integer","minimum":0,"default":0});
        let limit = || json!({"type":"integer","minimum":1,"maximum":500,"default":50});
        let search = || json!({"type":"string","maxLength":200,"default":""});
        let nullable = |inner: Value| json!({"anyOf":[inner,{"type":"null"}],"default":null});
        let (properties, required) = match self {
            Self::AgentGet => (json!({"agent_id":id()}), Some("agent_id")),
            Self::AgentList => (
                json!({
                    "limit":limit(),"offset":nonnegative(),
                    "team_id":nullable(json!({"type":"integer","exclusiveMinimum":0})),
                    "team_name":nullable(json!({"type":"string","minLength":1,"maxLength":255})),
                }),
                None,
            ),
            Self::AgentTeamList => (
                json!({"agent_id":id(),"limit":limit(),"skip":nonnegative()}),
                Some("agent_id"),
            ),
            Self::TeamList => (
                json!({"limit":limit(),"offset":nonnegative(),"search":search()}),
                None,
            ),
            Self::TeamMembers => (
                json!({
                    "team_id":{"type":"integer","exclusiveMinimum":0},
                    "kind":nullable(json!({"type":"string","enum":["agent","user"]})),
                    "limit":limit(),"offset":nonnegative(),"search":search(),
                }),
                Some("team_id"),
            ),
        };
        let mut schema =
            json!({"type":"object","properties":properties,"additionalProperties":false});
        if let Some(name) = required {
            schema["required"] = json!([name]);
        }
        schema
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ManagementScope {
    Usage,
    Team,
    All,
}

impl ManagementScope {
    fn from_local(value: Option<&str>) -> Self {
        // AgentAdmin's software fallback is Usage. Unlike general
        // Connection parameters, this delegation never inherits a Service
        // global value, forced or otherwise.
        match value {
            Some("team") => Self::Team,
            Some("all") => Self::All,
            _ => Self::Usage,
        }
    }

    fn delegation(self) -> Option<TeamDelegation> {
        match self {
            Self::Usage => None,
            Self::Team => Some(TeamDelegation::SharedTeam),
            Self::All => Some(TeamDelegation::All),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    pub scope: Scope,
    pub kind: Kind,
    pub service_id: i32,
    pub connection_id: i32,
    pub policy_state: State,
    pub policy_source: Source,
    /// Only the administrative operation uses this part of the authority.
    pub management_scope: Option<ManagementScope>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Definition {
    pub name: &'static str,
    pub description: &'static str,
    pub input_schema: Value,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Offer {
    pub binding: Binding,
    pub definition: Definition,
}

#[derive(Debug)]
pub enum Projection {
    Missing,
    Busy,
    Offers(Vec<Offer>),
}

struct NativeAgentAccount {
    account: Account,
    tools: Vec<IntegratedTool>,
}

enum AccountSnapshot {
    Missing,
    Busy,
    Bound(NativeAgentAccount),
}

/// Count active accounts before any capability filter. Agent is an optional,
/// integrated Service (can_disable=true is normal). A disabled account cannot
/// supply authority, and duplicate active historical accounts are ambiguous
/// even if only one would enable the chosen tool.
async fn lock_agent_account(tx: &mut Tx<'_>, agent: i32) -> Result<AccountSnapshot, Error> {
    let Some(service) = query_scalar::<_, i32>("SELECT id FROM public.services WHERE code='agent'")
        .fetch_optional(&mut **tx)
        .await?
    else {
        return Ok(AccountSnapshot::Missing);
    };
    if !query_scalar::<_, bool>("SELECT pg_try_advisory_xact_lock_shared(147,$1)")
        .bind(service)
        .fetch_one(&mut **tx)
        .await?
    {
        return Ok(AccountSnapshot::Busy);
    }
    let rows = query(
        "SELECT c.id, s.capabilities='[]'::jsonb AND nullif(s.task_config,'null'::jsonb) IS NULL AS local
         FROM public.connections c JOIN public.services s ON s.id=c.service_id
         WHERE c.agent_id=$1 AND c.service_id=$2 AND c.active AND s.code='agent'
         ORDER BY c.id LIMIT 2 FOR SHARE OF c,s",
    ).bind(agent).bind(service).fetch_all(&mut **tx).await?;
    let [row] = rows.as_slice() else {
        return Ok(AccountSnapshot::Missing);
    };
    if !row.try_get::<bool, _>("local")? {
        return Ok(AccountSnapshot::Missing);
    }
    // The existing Service owner recognizes the installed native definition
    // and its Conversation allowlist without loading credential values.
    let Some(tools) = integrated_connection_tools(&mut **tx, service).await? else {
        return Ok(AccountSnapshot::Missing);
    };
    Ok(AccountSnapshot::Bound(NativeAgentAccount {
        account: Account {
            connection: row.try_get("id")?,
            agent,
            service,
        },
        tools,
    }))
}

async fn lock_management_scope(
    tx: &mut Tx<'_>,
    account: Account,
) -> Result<ManagementScope, Error> {
    let value = query_scalar::<_, Option<String>>(
        "SELECT param_value FROM public.connection_params
         WHERE connection_id=$1 AND param_name='services.management_scope' FOR SHARE",
    )
    .bind(account.connection)
    .fetch_optional(&mut **tx)
    .await?
    .flatten();
    Ok(ManagementScope::from_local(value.as_deref()))
}

async fn current_manager(tx: &mut Tx<'_>, agent: i32) -> Result<Option<i32>, Error> {
    let manager = query_scalar::<_, i32>(
        "SELECT a.user_id FROM public.agents a
         WHERE a.id=$1 AND a.deleted_at IS NULL FOR SHARE OF a",
    )
    .bind(agent)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(manager) = manager else {
        return Ok(None);
    };
    // Legacy AgentAdmin uses the Agent's manager and all assigned roles. The
    // active role of the human participating in this chat is a separate gate.
    for privilege in ["AGENT_EDIT", "TEAM_ACCESS"] {
        if !lock_effective_privilege(tx, manager, None, privilege).await? {
            return Ok(None);
        }
    }
    Ok(Some(manager))
}

async fn live_room(tx: &mut Tx<'_>, scope: &Scope) -> Result<bool, Error> {
    if scope.room_id.is_empty() || scope.room_id.len() > 512 {
        return Ok(false);
    }
    // The room locator is not a user/role grant. The dispatcher must have
    // locked its authenticated target before calling this port.
    Ok(query_scalar::<_, i32>(
        "SELECT c.id FROM public.messenger_rooms r
         JOIN public.connections c ON c.id=r.connection_id AND c.active
         JOIN public.services s ON s.id=c.service_id AND s.code='chat'
         WHERE r.external_id=$1 AND r.deleted_at IS NULL AND r.conversation_type='text'
           AND c.id=$2 AND c.agent_id=$3 AND s.messenger_config->>'service'='internal'
         FOR SHARE OF r,c,s",
    )
    .bind(&scope.room_id)
    .bind(scope.messenger_connection_id)
    .bind(scope.agent_id)
    .fetch_optional(&mut **tx)
    .await?
    .is_some())
}

async fn prove_binding(
    tx: &mut Tx<'_>,
    scope: &Scope,
    native: &NativeAgentAccount,
    kind: Kind,
    tool: &IntegratedTool,
) -> Result<Option<Binding>, Error> {
    let Some(policy) = committed(tx, native.account, tool.name, "tool", tool.default_state).await?
    else {
        return Ok(None);
    };
    if policy.state == State::Disabled {
        return Ok(None);
    }
    let management_scope = if kind == Kind::AgentTeamList {
        let local = lock_management_scope(tx, native.account).await?;
        if local == ManagementScope::Usage
            || current_manager(tx, native.account.agent).await?.is_none()
        {
            return Ok(None);
        }
        Some(local)
    } else {
        None
    };
    Ok(Some(Binding {
        scope: scope.clone(),
        kind,
        service_id: native.account.service,
        connection_id: native.account.connection,
        policy_state: policy.state,
        policy_source: policy.source,
        management_scope,
    }))
}

fn registered_tool(native: &NativeAgentAccount, kind: Kind) -> Option<&IntegratedTool> {
    native
        .tools
        .iter()
        .find(|tool| tool.conversation_enabled && tool.name == kind.name())
}

/// Project the directory cohort, not the whole Chat catalogue. A missing
/// directory account does not make other tool families disappear.
pub async fn offers(tx: &mut Tx<'_>, scope: &Scope) -> Result<Projection, Error> {
    if !live_room(tx, scope).await? {
        return Ok(Projection::Missing);
    }
    match lock_local_runtime(tx, scope.agent_id).await? {
        Some(LocalRuntime::Ready) => (),
        None => return Ok(Projection::Busy),
        Some(_) => return Ok(Projection::Missing),
    }
    let native = match lock_agent_account(tx, scope.agent_id).await? {
        AccountSnapshot::Bound(native) => native,
        AccountSnapshot::Busy => return Ok(Projection::Busy),
        AccountSnapshot::Missing => return Ok(Projection::Missing),
    };
    let mut result = Vec::new();
    for kind in Kind::ALL {
        let Some(tool) = registered_tool(&native, kind) else {
            continue;
        };
        if let Some(binding) = prove_binding(tx, scope, &native, kind, tool).await? {
            result.push(Offer {
                binding,
                definition: Definition {
                    name: kind.name(),
                    description: tool.description,
                    input_schema: kind.input_schema(),
                },
            });
        }
    }
    Ok(Projection::Offers(result))
}

/// Give the Agent owner's roster read a real current delegation, not an
/// ambient HTTP grant. Agent rechecks the linked active manager and the
/// target's ownership and live team intersection before loading the page.
fn agent_admin_grant<'a, 'db>(
    tx: &'a mut Tx<'db>,
    agent: i32,
) -> Pin<Box<dyn Future<Output = Result<AgentTeamGrant, ReadFault>> + Send + 'a>> {
    Box::pin(async move {
        let native = match lock_agent_account(tx, agent).await? {
            AccountSnapshot::Bound(native) => native,
            AccountSnapshot::Busy => return Err(ReadFault::Busy),
            AccountSnapshot::Missing => return Err(ReadFault::Denied),
        };
        let Some(tool) = registered_tool(&native, Kind::AgentTeamList) else {
            return Err(ReadFault::Denied);
        };
        if !committed(tx, native.account, tool.name, "tool", tool.default_state)
            .await?
            .is_some_and(|policy| policy.state == State::Enabled)
        {
            return Err(ReadFault::Denied);
        }
        let delegation = lock_management_scope(tx, native.account)
            .await?
            .delegation()
            .ok_or(ReadFault::Denied)?;
        let manager_user_id = current_manager(tx, agent).await?.ok_or(ReadFault::Denied)?;
        let manager_is_global =
            lock_effective_privilege(tx, manager_user_id, None, "AGENT_MANAGE_ALL").await?;
        Ok(AgentTeamGrant {
            manager_user_id,
            manager_is_global,
            delegation,
        })
    })
}

fn arguments<T: serde::de::DeserializeOwned>(value: Value) -> Result<T, ReadFault> {
    serde_json::from_value(value).map_err(|_| ReadFault::Arguments)
}

async fn lock_exact_binding(
    tx: &mut Tx<'_>,
    scope: &Scope,
    sealed: &Binding,
) -> Result<(), ReadFault> {
    if scope != &sealed.scope
        || sealed.policy_state != State::Enabled
        || !live_room(tx, scope).await?
    {
        return Err(ReadFault::Denied);
    }
    match lock_local_runtime(tx, scope.agent_id).await? {
        Some(LocalRuntime::Ready) => (),
        None => return Err(ReadFault::Busy),
        Some(_) => return Err(ReadFault::Denied),
    }
    let native = match lock_agent_account(tx, scope.agent_id).await? {
        AccountSnapshot::Bound(native) => native,
        AccountSnapshot::Busy => return Err(ReadFault::Busy),
        AccountSnapshot::Missing => return Err(ReadFault::Denied),
    };
    let tool = registered_tool(&native, sealed.kind).ok_or(ReadFault::Denied)?;
    if prove_binding(tx, scope, &native, sealed.kind, tool)
        .await?
        .as_ref()
        != Some(sealed)
    {
        return Err(ReadFault::Denied);
    }
    Ok(())
}

/// Invoke a previously offered exact Enabled directory member. Ask remains
/// visible at projection but is not a grant to this read-only port.
/// The legacy scalar JSON text results stay strings; the AgentAdmin result
/// stays an object. The caller owns journalling and final round freshness.
pub async fn execute(
    tx: &mut Tx<'_>,
    scope: &Scope,
    sealed: &Binding,
    value: Value,
    language: Option<&str>,
) -> Result<Value, ReadFault> {
    lock_exact_binding(tx, scope, sealed).await?;
    Ok(match sealed.kind {
        Kind::AgentGet => {
            Value::String(directory::agent_get(tx, arguments(value)?, language).await?)
        }
        Kind::AgentList => Value::String(directory::agent_list(tx, arguments(value)?).await?),
        Kind::TeamList => Value::String(directory::team_list(tx, arguments(value)?).await?),
        Kind::TeamMembers => Value::String(directory::team_members(tx, arguments(value)?).await?),
        Kind::AgentTeamList => serde_json::to_value(
            directory::agent_team_list(tx, scope.agent_id, arguments(value)?, agent_admin_grant)
                .await?,
        )?,
    })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Replay {
    Ready,
    Changed,
    Busy,
}

/// Authorize delivery of the exact result already in the worker's durable
/// slot. Do not mount/list tools, replay the directory query, or substitute a
/// fresh result. The authenticated slot still binds its original tool call
/// and output; this checks current permissions and the administrative target.
pub async fn revalidate_result(
    tx: &mut Tx<'_>,
    scope: &Scope,
    sealed: &Binding,
    args: &Value,
    saved: &Value,
) -> Result<Replay, Error> {
    let decision = async {
        lock_exact_binding(tx, scope, sealed).await?;
        if sealed.kind == Kind::AgentTeamList {
            let args: directory::AgentTeamList = arguments(args.clone())?;
            if !saved.is_object()
                || saved["agent_id"].as_i64() != Some(args.agent_id)
                || saved["skip"].as_i64() != Some(args.skip)
                || saved["limit"].as_i64() != Some(args.limit)
                || !saved["items"].is_array()
                || saved["total"].as_i64().is_none_or(|total| total < 0)
            {
                return Err(ReadFault::Denied);
            }
            directory::lock_agent_team_target(tx, scope.agent_id, &args, agent_admin_grant).await?;
        } else if !saved.is_string() {
            return Err(ReadFault::Denied);
        }
        Ok(())
    }
    .await;
    match decision {
        Ok(()) => Ok(Replay::Ready),
        Err(ReadFault::Busy) => Ok(Replay::Busy),
        Err(ReadFault::Storage(error)) => Err(error),
        Err(_) => Ok(Replay::Changed),
    }
}
