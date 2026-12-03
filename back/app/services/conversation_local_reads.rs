//! Service-side catalogue and live policy witnesses for native Chat reads.
//! Offers are not Task/Document resource grants, and this module dispatches nothing.

use std::collections::{BTreeMap, BTreeSet};

use galaris_database::{Acquire, Error, Row, query, query_scalar};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{Tx, builtins, lock_active_connections};
use crate::function_policy::{Account, Source, State, committed_tools, lock_native_account};
use crate::permission_catalog::{integrated_connection_tools, registered_tool_default};

#[cfg(test)]
#[path = "conversation_local_read_tests.rs"]
mod tests;

/// Values come from the already authorized live Conversation target, not user
/// text or model arguments. For Tasks, room_id is the Messenger room locator
/// (the Task message group), not the internal messenger_rooms primary key.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LocalReadScope {
    pub agent_id: i32,
    pub messenger_connection_id: i32,
    pub room_id: String,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LocalReadKind {
    DocumentationCatalog,
    TaskGet,
    TaskList,
}

impl LocalReadKind {
    pub fn name(self) -> &'static str {
        match self {
            Self::DocumentationCatalog => "documentation_catalog",
            Self::TaskGet => "task_get",
            Self::TaskList => "task_list",
        }
    }

    fn for_tool(service: &str, name: &str) -> Option<Self> {
        match (service, name) {
            ("galaris", "documentation_catalog") => Some(Self::DocumentationCatalog),
            ("task", "task_get") => Some(Self::TaskGet),
            ("task", "task_list") => Some(Self::TaskList),
            _ => None,
        }
    }

    fn input_schema(self) -> Value {
        match self {
            Self::DocumentationCatalog => {
                json!({"type":"object","properties":{},"additionalProperties":false})
            }
            Self::TaskGet => json!({
                "type":"object","properties":{"task_id":{"type":"string"}},
                "required":["task_id"],"additionalProperties":false
            }),
            Self::TaskList => json!({
                "type":"object","properties":{"active_only":{"type":"boolean","default":false},
                    "limit":{"type":"integer","default":10}},
                "additionalProperties":false
            }),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LocalReadBinding {
    pub scope: LocalReadScope,
    pub service_id: i32,
    pub connection_id: i32,
    pub kind: LocalReadKind,
    pub policy_source: Source,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct LocalReadDefinition {
    pub name: &'static str,
    pub description: &'static str,
    pub input_schema: Value,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct LocalReadOffer {
    pub binding: LocalReadBinding,
    pub definition: LocalReadDefinition,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LocalRuntime {
    Ready,
    Unsupported,
    ExecuteDisabled,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum UnmountedReason {
    NoReadPort,
    Ask,
    AmbiguousAccount,
    UnsupportedAccount,
    RuntimeNotQualified,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct UnmountedTool {
    pub service_id: i32,
    pub connection_id: i32,
    pub name: &'static str,
    pub state: State,
    pub policy_source: Source,
    pub reason: UnmountedReason,
}

/// Catalogues that require other owners' protocol, dynamic tool discovery, or
/// non-integrated definitions. They do not prove the absence of tools.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct UnresolvedService {
    pub service_id: i32,
    pub connection_id: i32,
    pub native_names: Vec<String>,
    pub external_names: Vec<String>,
    pub malformed_declaration: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct LocalCatalogue {
    pub runtime: LocalRuntime,
    pub reads: Vec<LocalReadOffer>,
    pub unmounted: Vec<UnmountedTool>,
    pub unresolved: Vec<UnresolvedService>,
}

impl LocalCatalogue {
    /// The closed profile may select a single mounted read only when nothing
    /// else remains. A caller mounting multiple owners must account for each
    /// unmounted and unresolved name, not silently treat it as Disabled.
    pub fn sole_read(&self, kind: LocalReadKind) -> Option<&LocalReadOffer> {
        if self.runtime != LocalRuntime::Ready
            || !self.unmounted.is_empty()
            || !self.unresolved.is_empty()
        {
            return None;
        }
        let [read] = self.reads.as_slice() else {
            return None;
        };
        (read.binding.kind == kind).then_some(read)
    }
}

/// Produce offers for the first local, SDK-free read cohort. None means a
/// contended policy snapshot (no offer may be used). Exact room membership and
/// the calling human's live privileges remain with Conversation/Messenger.
pub async fn project_local_reads(
    tx: &mut Tx<'_>,
    scope: &LocalReadScope,
) -> Result<Option<LocalCatalogue>, Error> {
    let Some(rows) = lock_active_connections(tx, scope.agent_id).await? else {
        return Ok(None);
    };
    let mut scoped = false;
    let mut counts = BTreeMap::<String, usize>::new();
    for row in &rows {
        let code: &str = row.try_get("code")?;
        *counts.entry(code.to_owned()).or_default() += 1;
        if row.try_get::<i32, _>("id")? == scope.messenger_connection_id
            && code == "chat"
            && row.try_get::<Option<&str>, _>("messenger_kind")? == Some("internal")
            && !scope.room_id.is_empty()
            && scope.room_id.len() <= 512
        {
            scoped = true;
        }
    }
    let runtime = if scoped {
        let Some(runtime) = lock_local_runtime(tx, scope.agent_id).await? else {
            return Ok(None);
        };
        runtime
    } else {
        LocalRuntime::Unsupported
    };
    let mut catalogue = LocalCatalogue {
        runtime,
        reads: Vec::new(),
        unmounted: Vec::new(),
        unresolved: Vec::new(),
    };
    // The metadata depends on the Service, not the number of active accounts.
    let mut metadata = BTreeMap::new();
    let mut mounted_accounts = BTreeMap::new();
    for row in &rows {
        let service = row.try_get("service_id")?;
        let connection = row.try_get("id")?;
        let code: &str = row.try_get("code")?;
        let account = Account {
            service,
            connection,
            agent: scope.agent_id,
        };
        let integrated = crate::rest_catalogue::integrated(code);
        let builtin_allowlist = integrated || !row.try_get::<bool, _>("can_disable")?;
        let declared: Value = row.try_get("conversation_tools")?;
        let (mut native_names, external_names, malformed_declaration) = if builtin_allowlist {
            (
                builtins()
                    .get(code)
                    .into_iter()
                    .flatten()
                    .cloned()
                    .collect(),
                BTreeSet::new(),
                false,
            )
        } else {
            let (native, malformed_native) = declared_names(&declared, "native");
            let (external, malformed_external) = if row.try_get::<bool, _>("has_mcp")? {
                declared_names(&declared, "external")
            } else {
                (BTreeSet::new(), false)
            };
            (native, external, malformed_native || malformed_external)
        };
        if let std::collections::btree_map::Entry::Vacant(slot) = metadata.entry(service) {
            slot.insert(integrated_connection_tools(&mut **tx, service).await?);
        }
        let Some(tools) = &metadata[&service] else {
            if !register_unresolved(
                tx,
                account,
                &mut catalogue,
                native_names,
                external_names,
                malformed_declaration,
            )
            .await?
            {
                return Ok(None);
            }
            continue;
        };
        let candidates = tools
            .iter()
            .filter(|tool| tool.conversation_enabled && native_names.contains(tool.name))
            .collect::<Vec<_>>();
        let defaults = candidates
            .iter()
            .map(|tool| (tool.name, tool.default_state))
            .collect();
        let Some(decisions) = committed_tools(tx, &account, &defaults).await? else {
            return Ok(None);
        };
        for tool in candidates {
            native_names.remove(tool.name);
            let decision = decisions[tool.name];
            if decision.state == State::Disabled {
                continue;
            }
            let kind = LocalReadKind::for_tool(code, tool.name);
            let reason = match kind {
                None => Some(UnmountedReason::NoReadPort),
                Some(_) if counts[code] != 1 => Some(UnmountedReason::AmbiguousAccount),
                Some(_) if decision.state == State::Ask => Some(UnmountedReason::Ask),
                Some(_) if runtime != LocalRuntime::Ready => {
                    Some(UnmountedReason::RuntimeNotQualified)
                }
                Some(_) => {
                    if let std::collections::btree_map::Entry::Vacant(slot) =
                        mounted_accounts.entry(service)
                    {
                        slot.insert(lock_native_account(tx, scope.agent_id, code).await?);
                    }
                    (mounted_accounts[&service] != Some(account))
                        .then_some(UnmountedReason::UnsupportedAccount)
                }
            };
            if let Some(reason) = reason {
                catalogue.unmounted.push(UnmountedTool {
                    service_id: service,
                    connection_id: connection,
                    name: tool.name,
                    state: decision.state,
                    policy_source: decision.source,
                    reason,
                });
            } else if let Some(kind) = kind {
                catalogue.reads.push(LocalReadOffer {
                    binding: LocalReadBinding {
                        scope: scope.clone(),
                        service_id: service,
                        connection_id: connection,
                        kind,
                        policy_source: decision.source,
                    },
                    definition: LocalReadDefinition {
                        name: kind.name(),
                        description: tool.description,
                        input_schema: kind.input_schema(),
                    },
                });
            }
        }
        // A registered family can depend on configuration (for example
        // Messenger). Do not advertise absent registry entries as definitions,
        // nor certify that unresolved ones were disabled.
        if !register_unresolved(
            tx,
            account,
            &mut catalogue,
            native_names,
            external_names,
            malformed_declaration,
        )
        .await?
        {
            return Ok(None);
        }
    }
    catalogue.reads.sort_by_key(|offer| offer.binding.kind);
    Ok(Some(catalogue))
}

/// Bind the identical room/Agent, account, tool and policy source at dispatch.
/// A separate data-owner check still controls actual Task visibility/results.
pub async fn revalidate_local_read(
    tx: &mut Tx<'_>,
    scope: &LocalReadScope,
    sealed: &LocalReadBinding,
) -> Result<Option<bool>, Error> {
    if scope != &sealed.scope {
        return Ok(Some(false));
    }
    Ok(project_local_reads(tx, scope)
        .await?
        .map(|catalogue| catalogue.reads.iter().any(|offer| offer.binding == *sealed)))
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TaskReadDelegation {
    Personal,
    Team(Vec<i32>),
    All,
}

/// The legacy Task administration scope reads only the local management
/// parameter of its active account. The caller has already revalidated the
/// exact read offer. Re-lock the account (including the configuration fence)
/// before interpreting an absent parameter as the canonical personal default.
pub async fn task_read_delegation(
    tx: &mut Tx<'_>, binding: &LocalReadBinding,
) -> Result<Option<TaskReadDelegation>, Error> {
    if !matches!(binding.kind, LocalReadKind::TaskGet | LocalReadKind::TaskList) { return Ok(None); }
    let agent = binding.scope.agent_id;
    let Some(account) = lock_native_account(tx, agent, "task").await?
        .filter(|account| account.service == binding.service_id && account.connection == binding.connection_id)
    else { return Ok(None); };
    let local = query_scalar::<_, Option<String>>(
        "SELECT param_value FROM public.connection_params
           WHERE connection_id=$1 AND param_name='services.management_scope' FOR SHARE",
    ).bind(account.connection).fetch_optional(&mut **tx).await?.flatten();
    Ok(match local.as_deref() {
        None | Some("personal") => Some(TaskReadDelegation::Personal),
        Some("all") => Some(TaskReadDelegation::All),
        Some("team") => {
            // Same active-team union as Agent.team_agent_ids, not a human
            // manager scope or the two-sided peer-interaction policy. Hold
            // the actual membership rows so no granted peer can disappear
            // while its Task result is returned to the continuation.
            let mut ids = query_scalar::<_, i32>(
                "SELECT peer.agent_id FROM public.agent_teams own
                   JOIN public.agent_groups g ON g.id=own.team_id AND g.deleted_at IS NULL
                   JOIN public.agent_teams peer ON peer.team_id=g.id
                   JOIN public.agents a ON a.id=peer.agent_id AND a.deleted_at IS NULL
                  WHERE own.agent_id=$1 ORDER BY g.id,peer.agent_id FOR SHARE OF own,g,peer,a",
            ).bind(agent).fetch_all(&mut **tx).await?;
            ids.push(agent);
            ids.sort_unstable();
            ids.dedup();
            Some(TaskReadDelegation::Team(ids))
        }
        // A corrupt/unregistered local scope is not a proof of personal auth.
        Some(_) => None,
    })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DocumentationAccess {
    Allowed,
    Denied,
    Busy,
}

/// Product Knowledge bootstrap has no prepared action or invocation grant.
/// The Documentation owner's existing read rule accepts any active Galaris
/// account with Enabled, unlike Chat dispatch which needs one exact account.
pub async fn documentation_catalog_access(
    tx: &mut Tx<'_>,
    agent: i32,
) -> Result<DocumentationAccess, Error> {
    documentation_access(tx, agent, &[LocalReadKind::DocumentationCatalog.name()]).await
}

/// A normal autonomous search requires both live grants. This port cannot
/// mint an Ask permit or replace the transport's exact sealed account check.
pub async fn documentation_search_access(
    tx: &mut Tx<'_>,
    agent: i32,
) -> Result<DocumentationAccess, Error> {
    documentation_access(
        tx,
        agent,
        &[
            LocalReadKind::DocumentationCatalog.name(),
            "documentation_search",
        ],
    )
    .await
}

async fn documentation_access(
    tx: &mut Tx<'_>,
    agent: i32,
    names: &[&str],
) -> Result<DocumentationAccess, Error> {
    let Some(mut pending) = names
        .iter()
        .map(|&name| registered_tool_default("galaris", name).map(|state| (name, state)))
        .collect::<Option<BTreeMap<_, _>>>()
    else {
        return Ok(DocumentationAccess::Denied);
    };
    let Some(service) =
        query_scalar::<_, i32>("SELECT id FROM public.services WHERE code='galaris'")
            .fetch_optional(&mut **tx)
            .await?
    else {
        return Ok(DocumentationAccess::Denied);
    };
    if !query_scalar::<_, bool>("SELECT pg_try_advisory_xact_lock_shared(147,$1)")
        .bind(service)
        .fetch_one(&mut **tx)
        .await?
    {
        return Ok(DocumentationAccess::Busy);
    }
    let ids = query_scalar::<_, i32>(
        "SELECT c.id FROM public.connections c JOIN public.services s ON s.id=c.service_id
         WHERE s.id=$1 AND s.code='galaris' AND c.agent_id=$2 AND c.active
         ORDER BY c.id FOR SHARE OF s,c",
    )
    .bind(service)
    .bind(agent)
    .fetch_all(&mut **tx)
    .await?;
    for connection in ids {
        let account = Account {
            service,
            connection,
            agent,
        };
        if let Some(decisions) = committed_tools(tx, &account, &pending).await? {
            pending.retain(|name, _| decisions[name].state != State::Enabled);
            if pending.is_empty() {
                return Ok(DocumentationAccess::Allowed);
            }
        }
    }
    Ok(DocumentationAccess::Denied)
}

fn declared_names(value: &Value, origin: &str) -> (BTreeSet<String>, bool) {
    let Some(object) = value.as_object() else {
        return (BTreeSet::new(), true);
    };
    let Some(entries) = object.get(origin) else {
        return (BTreeSet::new(), false);
    };
    let Some(entries) = entries.as_array() else {
        return (BTreeSet::new(), true);
    };
    let names = entries
        .iter()
        .filter_map(Value::as_str)
        .filter(|name| !name.is_empty() && name.len() <= 255)
        .map(str::to_owned)
        .collect::<BTreeSet<_>>();
    // Duplicate names are a single declaration, not multiple authorities.
    let malformed = entries.iter().any(|entry| {
        entry
            .as_str()
            .is_none_or(|name| name.is_empty() || name.len() > 255)
    });
    (names, malformed)
}

async fn register_unresolved(
    tx: &mut Tx<'_>,
    account: Account,
    catalogue: &mut LocalCatalogue,
    native: BTreeSet<String>,
    external: BTreeSet<String>,
    malformed_declaration: bool,
) -> Result<bool, Error> {
    let defaults = native
        .iter()
        .chain(external.iter())
        .map(|name| (name.as_str(), State::Enabled))
        .collect();
    let Some(decisions) = committed_tools(tx, &account, &defaults).await? else {
        return Ok(false);
    };
    let retain = |name: &String| decisions[name.as_str()].state != State::Disabled;
    let native_names = native
        .iter()
        .filter(|name| retain(name))
        .cloned()
        .collect::<Vec<_>>();
    let external_names = external
        .iter()
        .filter(|name| retain(name))
        .cloned()
        .collect::<Vec<_>>();
    if !native_names.is_empty() || !external_names.is_empty() || malformed_declaration {
        catalogue.unresolved.push(UnresolvedService {
            service_id: account.service,
            connection_id: account.connection,
            native_names,
            external_names,
            malformed_declaration,
        });
    }
    Ok(true)
}

/// Live internal Conversation runtime witness shared by the mounted read
/// owners. None means a policy/Agent lock is currently contended.
pub async fn lock_local_runtime(tx: &mut Tx<'_>, agent: i32) -> Result<Option<LocalRuntime>, Error> {
    let mut attempt = (&mut **tx).begin().await?;
    let result = read_local_runtime(&mut attempt, agent).await;
    match result {
        Ok(runtime) => {
            attempt.commit().await?;
            Ok(Some(runtime))
        }
        Err(error) => {
            attempt.rollback().await?;
            if error
                .as_database_error()
                .and_then(|value| value.code())
                .as_deref()
                == Some("55P03")
            {
                Ok(None)
            } else {
                Err(error)
            }
        }
    }
}

async fn read_local_runtime(tx: &mut Tx<'_>, agent: i32) -> Result<LocalRuntime, Error> {
    // Same local target as the native Deep proof. An assigned provider has a
    // different policy-resolution owner, and is outside this initial cohort.
    let local = query_scalar::<_, bool>(
        "SELECT a.agent_driver='internal' AND NOT EXISTS
            (SELECT FROM public.agent_harnesses h WHERE h.agent_id=a.id)
         FROM public.agents a WHERE a.id=$1 AND a.deleted_at IS NULL FOR SHARE OF a NOWAIT",
    )
    .bind(agent)
    .fetch_optional(&mut **tx)
    .await?;
    if local != Some(true) {
        return Ok(LocalRuntime::Unsupported);
    }
    const POLICY: &str = "SELECT policy FROM public.harness_execution_configurations
        WHERE provider_code='internal' FOR SHARE NOWAIT";
    let mut policy: Option<Value> = query_scalar(POLICY).fetch_optional(&mut **tx).await?;
    if policy.is_none() {
        // A first policy revision inserts a row. Use the same absent-row fence
        // as Harness provisioning so defaults remain true through commit.
        query("LOCK TABLE public.harness_execution_configurations IN SHARE MODE NOWAIT")
            .execute(&mut **tx)
            .await?;
        policy = query_scalar(POLICY).fetch_optional(&mut **tx).await?;
    }
    let Some(policy) = policy else {
        return Ok(LocalRuntime::Ready);
    };
    let Some(policy) = policy.as_object() else {
        return Ok(LocalRuntime::Unsupported);
    };
    let Some(disabled) = policy.get("disabled_capabilities") else {
        return Ok(LocalRuntime::Ready);
    };
    let Ok(disabled) = serde_json::from_value::<Vec<String>>(disabled.clone()) else {
        return Ok(LocalRuntime::Unsupported);
    };
    // execute governs calls. Without taskless_runs the owner cannot use this
    // direct Conversation route even when a Task runtime could still execute.
    Ok(
        if disabled
            .iter()
            .any(|feature| matches!(feature.as_str(), "execute" | "taskless_runs"))
        {
            LocalRuntime::ExecuteDisabled
        } else {
            LocalRuntime::Ready
        },
    )
}
