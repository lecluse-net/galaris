//! Read one native catalogue under the caller's locks. Nothing here is an
//! execution permit. Each list, approval, effect and grant recheck starts fresh.
use super::*;
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
};

type Tx<'a> = Transaction<'a, Postgres>;
type Account = (i32, i32);
type Policy = (Capability<'static>, capabilities::Resolution<'static>);

// Mail visibility depends on the operation, even when no rows are found.
// Calendar selects the same rows and projects one flag per operation.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Candidates {
    Calendar,
    Mail {
        shared: bool,
        messages: bool,
        writable: bool,
    },
}

#[derive(Default)]
struct Reads {
    manager: Option<Option<i32>>,
    execute: Option<bool>,
    accounts: BTreeMap<String, Option<Account>>,
    empty: BTreeSet<Candidates>,
    chat: Option<(Account, bool)>,
    scopes: BTreeMap<i32, Option<String>>,
    privileges: BTreeMap<String, bool>,
    policies: BTreeMap<Account, Vec<Policy>>,
}

pub(crate) struct Catalogue {
    transaction: usize,
    agent: i32,
    configured: Option<std::sync::Arc<Vec<crate::app::tools::ConfiguredTool>>>,
    reads: RefCell<Reads>,
}

tokio::task_local! { static CATALOGUE: Catalogue; }

impl Catalogue {
    /// Scope the observations to one read-only future. A different transaction
    /// on the same task cannot see them. Spawned tasks do not inherit them.
    pub(crate) fn new(tx: &Tx<'_>, agent: i32) -> Self {
        Self {
            transaction: std::ptr::from_ref(tx).addr(),
            agent,
            configured: None,
            reads: RefCell::default(),
        }
    }

    pub(crate) async fn prepare(
        mut self, tx: &mut Tx<'_>, tools: crate::app::tools::Tools<'_>,
    ) -> Result<Self, InferenceError> {
        self.configured = Some(tools.get_tools(tx).await.map_err(|_| InferenceError::Storage)?);
        Ok(self)
    }

    pub(crate) fn scope<F: Future + Send>(
        self,
        render: F,
    ) -> impl Future<Output = F::Output> + Send {
        CATALOGUE.scope(self, render)
    }

    /// The default policy has no row to lock. Catch a first configuration
    /// inserted while enumerating the tools before releasing any definitions.
    pub(crate) async fn finish(tx: &mut Tx<'_>) -> Result<(), InferenceError> {
        if execute(tx) == Some(true) {
            super::check_internal_execute(tx).await?;
        }
        // A missing channel override can also have an enabled default.
        if let Some((account, true)) = with(tx, |_, reads| reads.chat).flatten()
            && !read_chat(tx, account).await?
        {
            return Err(InferenceError::Forbidden);
        }
        Ok(())
    }
}

fn with<T>(tx: &Tx<'_>, f: impl FnOnce(i32, &mut Reads) -> T) -> Option<T> {
    CATALOGUE
        .try_with(|c| {
            (c.transaction == std::ptr::from_ref(tx).addr())
                .then(|| f(c.agent, &mut c.reads.borrow_mut()))
        })
        .ok()
        .flatten()
}

impl Candidates {
    pub(crate) fn empty(self, tx: &Tx<'_>, agent: i32) -> bool {
        with(tx, |owner, reads| {
            owner == agent && reads.empty.contains(&self)
        })
        .unwrap_or(false)
    }

    pub(crate) fn remember_empty(self, tx: &Tx<'_>, agent: i32) {
        with(tx, |owner, reads| {
            if owner == agent {
                reads.empty.insert(self);
            }
        });
    }
}

async fn read_chat(tx: &mut Tx<'_>, account: Account) -> Result<bool, InferenceError> {
    use crate::app::services::providers::messenger::native_input;
    Ok(native_input::channel_enabled(tx)
        .await
        .map_err(|_| InferenceError::Storage)?
        && native_input::connection_channel_enabled(tx, account.0, account.1)
            .await
            .map_err(|_| InferenceError::Storage)?)
}

pub(super) async fn require_chat(tx: &mut Tx<'_>, account: Account) -> Result<(), InferenceError> {
    let allowed = match with(tx, |_, reads| reads.chat).flatten() {
        Some((pair, enabled)) if pair == account => enabled,
        _ => {
            let enabled = read_chat(tx, account).await?;
            with(tx, |_, reads| reads.chat = Some((account, enabled)));
            enabled
        }
    };
    allowed.then_some(()).ok_or(InferenceError::Forbidden)
}

pub(super) fn manager(tx: &Tx<'_>, agent: i32) -> Option<Option<i32>> {
    with(tx, |owner, reads| {
        (agent == owner).then_some(reads.manager).flatten()
    })
    .flatten()
}

pub(super) fn remember_manager(tx: &Tx<'_>, agent: i32, manager: Option<i32>) {
    with(tx, |owner, reads| {
        if owner == agent {
            reads.manager = Some(manager);
        }
    });
}

pub(super) fn execute(tx: &Tx<'_>) -> Option<bool> {
    with(tx, |_, reads| reads.execute).flatten()
}

pub(super) fn remember_execute(tx: &Tx<'_>, allowed: bool) {
    with(tx, |_, reads| reads.execute = Some(allowed));
}

pub(super) fn account(tx: &Tx<'_>, agent: i32, code: &str) -> Option<Option<Account>> {
    with(tx, |owner, reads| {
        if agent == owner {
            reads.accounts.get(code).copied()
        } else {
            None
        }
    })
    .flatten()
}

pub(super) fn remember_account(tx: &Tx<'_>, agent: i32, code: &str, account: Option<Account>) {
    with(tx, |owner, reads| {
        if owner == agent {
            reads.accounts.insert(code.to_owned(), account);
        }
    });
}

pub(super) fn scope(tx: &Tx<'_>, connection: i32) -> Option<Option<String>> {
    with(tx, |_, reads| reads.scopes.get(&connection).cloned()).flatten()
}

pub(super) fn remember_scope(tx: &Tx<'_>, connection: i32, scope: &Option<String>) {
    with(tx, |_, reads| {
        reads.scopes.insert(connection, scope.clone());
    });
}

/// Lock only the privileges actually tested by the declarations. Outside a
/// catalogue or for any other manager the ordinary live query is mandatory.
pub(in crate::app::services) async fn manager_grants(
    tx: &mut Tx<'_>,
    manager: i32,
    codes: &[&str],
) -> Result<BTreeSet<String>, sqlx::Error> {
    use crate::core::authorize::lock_granted_codes_in;
    let Some((mut granted, missing)) = with(tx, |_, reads| {
        (reads.manager == Some(Some(manager))).then(|| {
            let mut granted = BTreeSet::new();
            let mut missing = Vec::new();
            for &code in codes {
                match reads.privileges.get(code) {
                    Some(true) => {
                        granted.insert(code.to_owned());
                    }
                    Some(false) => (),
                    None => missing.push(code),
                }
            }
            (granted, missing)
        })
    })
    .flatten() else {
        return lock_granted_codes_in(tx, manager, None, codes).await;
    };
    if !missing.is_empty() {
        let locked = lock_granted_codes_in(tx, manager, None, &missing).await?;
        with(tx, |_, reads| {
            for code in missing {
                reads
                    .privileges
                    .insert(code.to_owned(), locked.contains(code));
            }
        });
        granted.extend(locked);
    }
    Ok(granted)
}

/// Batch only native declarations belonging to the exact locked account.
/// Other capabilities, including shared mailboxes, keep their own resolver.
pub(super) async fn policy(
    tx: &mut Tx<'_>,
    account: Account,
    capability: Capability<'_>,
) -> Result<Option<capabilities::Resolution<'static>>, InferenceError> {
    if !capability.native || capability.kind != Kind::Tool {
        return Ok(None);
    }
    if let Some(policy) = CATALOGUE.try_with(|c| {
        if c.transaction != std::ptr::from_ref(tx).addr() {
            return None;
        }
        c.configured.as_ref()?.iter().find(|item| {
            item.account == account && item.tool.name == capability.name
                && item.tool.capability().default == capability.default
        }).map(|item| item.policy)
    }).ok().flatten() {
        return Ok(Some(policy));
    }
    let Some(to_load) = with(tx, |_, reads| {
        if reads.policies.contains_key(&account) {
            return None;
        }
        reads
            .accounts
            .iter()
            .find_map(|(code, pair)| (*pair == Some(account)).then(|| code.clone()))
    }) else {
        return Ok(None);
    };
    if let Some(code) = to_load {
        let tools: Vec<_> = for_configuration(&code, false).collect();
        let states = tool_policies(tx, account.0, Some(account.1), &tools).await?;
        let policies = tools
            .iter()
            .map(|tool| tool.capability())
            .zip(states)
            .collect();
        with(tx, |_, reads| {
            reads.policies.insert(account, policies);
        });
    }
    Ok(with(tx, |_, reads| {
        reads
            .policies
            .get(&account)?
            .iter()
            .find_map(|(tool, resolution)| {
                (tool.name == capability.name && tool.default == capability.default)
                    .then_some(*resolution)
            })
    })
    .flatten())
}
