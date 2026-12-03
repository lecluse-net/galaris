//! Conversation adapter for the two native Task reads. The caller owns the
//! live round, verified Target, physical tool request and encrypted receipt.
//! This module never executes or reconstructs a read during receipt replay.

use galaris_database::{Error, Postgres, Transaction};
use galaris_messenger::standalone_room_write::Target;
use galaris_services::conversation_catalog::{
    LocalReadBinding, LocalReadKind, LocalReadScope, TaskReadDelegation,
    revalidate_local_read, task_read_delegation,
};
use galaris_task::conversation_read::{self as task, Delegation, RoomScope, SavedRead};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

#[cfg(test)]
#[path = "standalone_task_read_tool_tests.rs"]
mod tests;

type Tx<'a> = Transaction<'a, Postgres>;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Get { task_id: String }

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct List {
    #[serde(default)]
    active_only: bool,
    #[serde(default = "ten")]
    limit: i64,
}

const fn ten() -> i64 { 10 }

enum Request { Get(String), List(List) }

impl Request {
    fn parse(binding: &LocalReadBinding, name: &str, arguments: &Value) -> Option<Self> {
        if binding.kind.name() != name || !arguments.is_object() { return None; }
        match binding.kind {
            LocalReadKind::TaskGet => {
                let get: Get = serde_json::from_value(arguments.clone()).ok()?;
                Some(Self::Get(task::task_selector(&get.task_id)?))
            }
            LocalReadKind::TaskList => Some(Self::List(serde_json::from_value(arguments.clone()).ok()?)),
            LocalReadKind::DocumentationCatalog => None,
        }
    }

    fn targets(&self, result: &Value) -> Option<(SavedRead, Vec<String>)> {
        let target = |value: &Value| {
            let id = value["id"].as_str()?;
            (task::task_selector(id).as_deref() == Some(id)
                && value["resource_uri"] == format!("galaris://task/{id}"))
                .then(|| id.to_owned())
        };
        match self {
            Self::Get(expected) => {
                let id = target(result)?;
                (expected == &id && result["result"].is_string())
                    .then_some((SavedRead::Get, vec![id]))
            }
            Self::List(args) => {
                let rows = result.as_array()?;
                if rows.len() > args.limit.clamp(1, 20) as usize { return None; }
                let ids = rows.iter().map(|row| {
                    if row["conversation_scope_match"] != true || row.get("result").is_some() {
                        return None;
                    }
                    target(row)
                }).collect::<Option<Vec<_>>>()?;
                Some((SavedRead::List, ids))
            }
        }
    }
}

/// Store with the round's sealed tool request. The worker must compare that
/// request to the original physical provider receipt before using this value.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Receipt {
    binding: LocalReadBinding,
    room: String,
    requester: i32,
    arguments: Value,
    delegation: [u8; 32],
    result: Value,
}

impl Receipt {
    pub fn result(&self) -> &Value { &self.result }
}

fn scope(target: &Target) -> RoomScope<'_> {
    // The historical model tool filters Task.message_group_id by the room
    // UUID. Services bind the independently verified external locator below.
    RoomScope { room: &target.room, connection: target.connection, agent: target.agent, requester: target.requester }
}

fn delegation(scope: &TaskReadDelegation) -> Delegation<'_> {
    match scope {
        TaskReadDelegation::Personal => Delegation::Own,
        TaskReadDelegation::Team(ids) => Delegation::Agents(ids),
        TaskReadDelegation::All => Delegation::Global,
    }
}

fn witness(scope: &TaskReadDelegation) -> [u8; 32] {
    let mut digest = Sha256::new();
    digest.update(b"galaris-conversation-task-read-delegation/v1");
    match scope {
        TaskReadDelegation::Personal => digest.update([0]),
        TaskReadDelegation::Team(ids) => {
            digest.update([1]);
            for id in ids { digest.update(id.to_be_bytes()); }
        }
        TaskReadDelegation::All => digest.update([2]),
    }
    digest.finalize().into()
}

async fn authority(
    tx: &mut Tx<'_>, target: &Target, binding: &LocalReadBinding,
) -> Result<Option<TaskReadDelegation>, Error> {
    if !target.active || target.requester <= 0 { return Ok(None); }
    let service_scope = LocalReadScope {
        agent_id: target.agent,
        messenger_connection_id: target.connection,
        room_id: target.room_locator.clone(),
    };
    if revalidate_local_read(tx, &service_scope, binding).await? != Some(true) {
        return Ok(None);
    }
    task_read_delegation(tx, binding).await
}

/// Run once after a live native offer and closed physical tool request. The
/// Task owner locks access to every disclosed row before the caller can save
/// this receipt and release its continuation. None means unavailable.
pub async fn invoke(
    tx: &mut Tx<'_>, target: &Target, binding: &LocalReadBinding, name: &str, arguments: &Value,
) -> Result<Option<Receipt>, Error> {
    let Some(request) = Request::parse(binding, name, arguments) else { return Ok(None); };
    let Some(grant) = authority(tx, target, binding).await? else { return Ok(None); };
    let room = scope(target);
    let result = match &request {
        Request::Get(id) => {
            let Some(result) = task::get(tx, &room, delegation(&grant), id).await? else { return Ok(None); };
            result
        }
        Request::List(args) => Value::Array(task::list(tx, &room, delegation(&grant), args.active_only, args.limit).await?),
    };
    let Some((kind, ids)) = request.targets(&result) else { return Ok(None); };
    if !task::revalidate_targets(tx, &room, delegation(&grant), kind, &ids).await? { return Ok(None); }
    Ok(Some(Receipt {
        binding: binding.clone(), room: target.room.clone(), requester: target.requester,
        arguments: arguments.clone(), delegation: witness(&grant), result,
    }))
}

/// Reauthorize the saved observation, not today's result. If the Service,
/// selected room owner, delegation or any saved Task no longer matches, the
/// caller must not submit or publish this receipt to the provider.
pub async fn revalidate_result(
    tx: &mut Tx<'_>, target: &Target, binding: &LocalReadBinding,
    name: &str, arguments: &Value, receipt: &Receipt,
) -> Result<bool, Error> {
    if &receipt.binding != binding || receipt.room != target.room || receipt.requester != target.requester
        || &receipt.arguments != arguments
    { return Ok(false); }
    let Some((kind, ids)) = Request::parse(binding, name, arguments)
        .and_then(|request| request.targets(&receipt.result)) else { return Ok(false); };
    let Some(grant) = authority(tx, target, binding).await? else { return Ok(false); };
    if receipt.delegation != witness(&grant) { return Ok(false); }
    task::revalidate_targets(tx, &scope(target), delegation(&grant), kind, &ids).await
}
