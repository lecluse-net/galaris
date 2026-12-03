//! Durable cold Codex directory provisioning. This owner does not configure,
//! start, deprovision, or publish a usable runtime.

use std::{future::Future, pin::Pin};

use galaris_database::{Error, PgConnection, PgPool, Postgres, Transaction, query};
use galaris_params::ParameterEncryption;
use galaris_user::access::{BoundCredential, lock_bound_credential};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    manager_creation::{ColdCreation, CreationFailure, PreflightFailure, ReceiptFailure},
    selection_write,
    status::{ManagerClient, ManagerEndpoint},
};

#[path = "managed_provision_storage.rs"]
mod storage;
use storage::{AgentWitness, Identity, Journal, Phase};

#[derive(Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Requester {
    pub user_id: i32,
    pub role_id: Option<i32>,
    /// Exact revocation identity, not a bearer token.
    pub credential: BoundCredential,
}

pub type GateFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T, Error>> + Send + 'a>>;

pub const QUEUE_PAGE_SIZE: usize = 8;

/// Enumerate only staged or unresolved directory work. The exact journal and
/// live authority are still locked and checked by advance before any HTTP.
pub async fn candidates(pool: &PgPool, after_agent: i32) -> Result<Vec<i32>, Error> {
    storage::candidates(pool, after_agent).await
}

/// Composition supplies the owning role and Task policies. Both run in the
/// transaction that owns the state change, before it can leave for the wire.
#[derive(Clone, Copy)]
pub struct Gates {
    /// Returns None when the actor no longer has AGENT_EDIT on the bound role,
    /// otherwise Some(global Agent scope). Must hold the role/grant locks.
    pub lock_role: for<'a, 'db> fn(
        &'a mut Transaction<'db, Postgres>,
        i32,
        Option<i32>,
    ) -> GateFuture<'a, Option<bool>>,
    /// True means an open Task blocks the change. Called under the Agent row
    /// lock, with the same Task exclusion as preference edits.
    pub has_task_blocker: for<'a> fn(&'a mut PgConnection, i32) -> GateFuture<'a, bool>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Admission {
    Rejected,
    Staged(Uuid),
}

/// Called only after the HTTP composition authenticates the human request.
/// A pending Codex choice, live scope, Task guard and configured manager
/// are checked together. No remote request happens here.
pub async fn stage(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    requester: Requester,
    gates: Gates,
    encryption: &ParameterEncryption,
) -> Result<Admission, Error> {
    let Some(witness) = lock_authority(tx, agent, &requester, gates).await? else {
        return Ok(Admission::Rejected);
    };
    let Some(binding) = storage::manager_binding(tx).await? else {
        return Ok(Admission::Rejected);
    };
    if ManagerEndpoint::load(tx, encryption).await?.is_none()
        || !selection_write::lock_pending_codex(tx, agent).await?
    {
        return Ok(Admission::Rejected);
    }
    let Some(slot) = storage::pending_slot(tx, agent).await? else {
        return Ok(Admission::Rejected);
    };
    let operation = storage::new_operation(tx).await?;
    let Some(creation) = ColdCreation::new(&witness.code, operation) else {
        return Ok(Admission::Rejected);
    };
    let journal = Journal::queued(slot, witness, requester, binding, &creation);
    if !storage::stage(tx, &journal).await? {
        return Ok(Admission::Rejected);
    }
    Ok(Admission::Staged(operation))
}

#[derive(Debug, PartialEq, Eq)]
pub enum Progress {
    Ineligible,
    /// Includes an exact receipt already persisted by another worker.
    DirectoryCreated,
    /// The invocation can prove that it rejected the operation before POST.
    NotSubmitted(PreflightFailure),
    /// No exact manager proof. Only a future receipt read is safe.
    Unconfirmed(ReceiptFailure),
}

enum Mode {
    Submit,
    Reconcile,
}

/// Run one work turn for an exact staged assignment. The sole physical POST
/// eligibility is consumed durably before any manager I/O. Resumptions use
/// the same receiver receipt GET even if the earlier process may have died
/// just before sending. No SQL transaction is held during either HTTP call.
pub async fn advance(
    pool: &PgPool,
    client: &ManagerClient,
    encryption: &ParameterEncryption,
    gates: Gates,
    agent: i32,
) -> Result<Progress, Error> {
    let mut tx = worker_transaction(pool).await?;
    let Some(hint) = storage::read(&mut tx, agent, false).await? else {
        return Ok(Progress::Ineligible);
    };
    let Some(journal) = lock_work(&mut tx, &hint.identity, gates).await? else {
        return Ok(Progress::Ineligible);
    };
    let Some(creation) = journal.identity.creation() else {
        return Ok(Progress::Ineligible);
    };
    let mode = match journal.phase {
        Phase::Queued => {
            if !storage::advance(&mut tx, &journal, Phase::Submitted).await? {
                return Ok(Progress::Ineligible);
            }
            Mode::Submit
        }
        Phase::Submitted => Mode::Reconcile,
        Phase::DirectoryCreated => return Ok(Progress::DirectoryCreated),
        Phase::NotSubmitted => return Ok(Progress::Ineligible),
    };
    let Some(manager) = ManagerEndpoint::load(&mut tx, encryption).await? else {
        return Ok(Progress::Ineligible);
    };
    tx.commit().await?;

    let observed = match mode {
        Mode::Submit => client.create_codex_once(&manager, &creation).await,
        Mode::Reconcile => client
            .reconcile_codex_creation(&manager, &creation)
            .await
            .map_err(CreationFailure::Unconfirmed),
    };
    let (phase, progress) = match observed {
        Ok(_) => (Phase::DirectoryCreated, Progress::DirectoryCreated),
        Err(CreationFailure::NotSubmitted(reason)) => {
            (Phase::NotSubmitted, Progress::NotSubmitted(reason))
        }
        Err(CreationFailure::Unconfirmed(reason)) => return Ok(Progress::Unconfirmed(reason)),
    };

    // Do not adopt a completed manager response after a role, credential,
    // Agent, harness, Task or manager configuration change.
    let mut tx = worker_transaction(pool).await?;
    let Some(current) = lock_work(&mut tx, &journal.identity, gates).await? else {
        return Ok(Progress::Ineligible);
    };
    if current.phase == Phase::DirectoryCreated {
        return Ok(Progress::DirectoryCreated);
    }
    if current.phase != Phase::Submitted || !storage::advance(&mut tx, &current, phase).await? {
        return Ok(Progress::Ineligible);
    }
    tx.commit().await?;
    Ok(progress)
}

async fn worker_transaction(pool: &PgPool) -> Result<Transaction<'static, Postgres>, Error> {
    let mut tx = pool.begin().await?;
    // Releasing a timed-out client future is not necessarily a PostgreSQL
    // cancel. Bound its lock acquisition at the server as well.
    query("SET LOCAL lock_timeout='500ms'")
        .execute(&mut *tx)
        .await?;
    Ok(tx)
}

async fn lock_work(
    db: &mut Transaction<'_, Postgres>,
    expected: &Identity,
    gates: Gates,
) -> Result<Option<Journal>, Error> {
    let agent = expected.agent.id;
    if lock_authority(db, agent, &expected.requester, gates)
        .await?
        .as_ref()
        != Some(&expected.agent)
        || storage::manager_binding(db).await?.as_ref() != Some(&expected.manager_binding)
    {
        return Ok(None);
    }
    let Some(current) = storage::read(db, agent, true).await? else {
        return Ok(None);
    };
    Ok((current.identity == *expected).then_some(current))
}

async fn lock_authority(
    db: &mut Transaction<'_, Postgres>,
    agent: i32,
    requester: &Requester,
    gates: Gates,
) -> Result<Option<AgentWitness>, Error> {
    let Some(global) = (gates.lock_role)(db, requester.user_id, requester.role_id).await? else {
        return Ok(None);
    };
    if !lock_bound_credential(db, requester.user_id, &requester.credential).await? {
        return Ok(None);
    }
    match selection_write::lock_agent(db, requester.user_id, global, i64::from(agent)).await {
        Ok(_) => {}
        Err(selection_write::Rejection::Database(error)) => return Err(error),
        Err(_) => return Ok(None),
    }
    let Some(witness) = storage::agent(db, agent).await? else {
        return Ok(None);
    };
    if (gates.has_task_blocker)(db, agent).await? {
        return Ok(None);
    }
    Ok(Some(witness))
}

#[cfg(test)]
#[path = "managed_provision_tests.rs"]
mod tests;
