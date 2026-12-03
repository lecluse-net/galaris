//! Re-prove the bundled Skills and deterministically resume their pure reads.
//!
//! The round runner owns the lease, the verified LLM receipts, and the single
//! encrypted checkpoint. This component never submits an inference, grants
//! a service invocation, or independently writes a round checkpoint.

use std::collections::BTreeSet;

use galaris_database::{Error, Postgres, Transaction};
use galaris_harness::bootstrap_chat_catalogue::{
    Manifest, Projection, Receipt, Resource, owns_tool,
};
use galaris_services::conversation_catalog::{DocumentationAccess, documentation_catalog_access};
use galaris_skill::standalone_catalogue_read::bootstrap_chat_catalogue as skill;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

type Tx<'a> = Transaction<'a, Postgres>;

// Local checkpoint bounds, not authorization or LLM usage limits. The round
// owner still enforces the lower of its own admitted request/tool budgets.
const MAX_RECORDS: usize = 32;
const MAX_ARGUMENT_BYTES: usize = 64 * 1024;
const MAX_REPLAY_BYTES: usize = 2 * 1024 * 1024;

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Binding {
    agent: i32,
    witness: skill::Witness,
}

impl Binding {
    pub(super) fn digest(&self) -> Result<[u8; 32], &'static str> {
        digest(self, "invalid Chat Skill binding")
    }
}

pub(super) enum Admission {
    Skills(Binding),
    Empty,
    Unsupported,
    Busy,
}

async fn admit(tx: &mut Tx<'_>, agent: i32) -> Result<skill::Admission, Error> {
    skill::admit(tx, agent, |tx, agent| {
        Box::pin(async move {
            Ok(match documentation_catalog_access(tx, agent).await? {
                DocumentationAccess::Allowed => skill::KnowledgeAccess::Allowed,
                DocumentationAccess::Denied => skill::KnowledgeAccess::Denied,
                DocumentationAccess::Busy => skill::KnowledgeAccess::Busy,
            })
        })
    })
    .await
}

/// Call inside the same transaction in which the caller proves the round's
/// room, Agent and actor authority. Enabled Skills grant no new tool rights.
pub(super) async fn prove(tx: &mut Tx<'_>, agent: i32) -> Result<Admission, Error> {
    if agent <= 0 {
        return Ok(Admission::Unsupported);
    }
    Ok(match admit(tx, agent).await? {
        skill::Admission::Catalogue(catalogue) => Admission::Skills(Binding {
            agent,
            witness: catalogue.witness().clone(),
        }),
        skill::Admission::Empty => Admission::Empty,
        skill::Admission::Busy => Admission::Busy,
        skill::Admission::Unsupported => Admission::Unsupported,
    })
}

/// Identity and arguments from a closed, round-scoped physical LLM receipt.
/// Not constructed from HTTP parameters, stream deltas, or free-form text.
/// The current round transport must prove at most one call per serial slot.
#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Request {
    pub slot: u32,
    pub ledger_id: String,
    pub item_id: String,
    pub call_id: String,
    pub name: String,
    pub arguments: Value,
}

fn token(value: &str, max: usize) -> bool {
    !value.is_empty()
        && value.len() <= max
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

impl Request {
    fn valid(&self) -> bool {
        token(&self.ledger_id, 200)
            && token(&self.item_id, 200)
            && token(&self.call_id, 200)
            && token(&self.name, 64)
            && self.arguments.is_object()
            && serde_json::to_vec(&self.arguments)
                .is_ok_and(|bytes| bytes.len() <= MAX_ARGUMENT_BYTES)
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Record {
    request: Request,
    success: bool,
    content_sha256: [u8; 32],
    model_sha256: [u8; 32],
}

impl Record {
    fn new(request: Request, receipt: &Receipt) -> Self {
        Self {
            request,
            success: receipt.success,
            content_sha256: Sha256::digest(receipt.content.as_bytes()).into(),
            model_sha256: Sha256::digest(receipt.model_content().as_bytes()).into(),
        }
    }

    fn matches(&self, receipt: &Receipt) -> bool {
        let content: [u8; 32] = Sha256::digest(receipt.content.as_bytes()).into();
        let model: [u8; 32] = Sha256::digest(receipt.model_content().as_bytes()).into();
        self.success == receipt.success
            && self.content_sha256 == content
            && self.model_sha256 == model
    }
}

/// A compact part of the one encrypted round checkpoint, not a second store.
/// Accepted model text is never duplicated into the checkpoint. Replay only
/// reconstructs byte-identical results from the currently re-proved packages.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Journal {
    binding: Binding,
    records: Vec<Record>,
}

pub(super) struct Prepared {
    previous: [u8; 32],
    record: Record,
}

impl Journal {
    pub(super) fn new(binding: Binding) -> Self {
        Self {
            binding,
            records: Vec::new(),
        }
    }

    /// The caller checks these exact requests against its immutable ledger
    /// evidence before using the reconstructed output for a new submission.
    pub(super) fn requests(&self) -> impl ExactSizeIterator<Item = &Request> {
        self.records.iter().map(|record| &record.request)
    }

    fn digest(&self) -> Result<[u8; 32], &'static str> {
        self.digest_prefix(&self.records)
    }

    fn digest_prefix(&self, records: &[Record]) -> Result<[u8; 32], &'static str> {
        #[derive(Serialize)]
        struct Prefix<'a> {
            binding: &'a Binding,
            records: &'a [Record],
        }
        digest(
            &Prefix {
                binding: &self.binding,
                records,
            },
            "invalid Chat Skill journal",
        )
    }

    fn records_before(&self, slot: Option<u32>) -> Result<&[Record], &'static str> {
        if self.records.len() > MAX_RECORDS
            || self
                .records
                .windows(2)
                .any(|pair| pair[0].request.slot >= pair[1].request.slot)
        {
            return Err("invalid order or size of Chat Skill journal");
        }
        let count = slot.map_or(self.records.len(), |slot| {
            self.records
                .partition_point(|record| record.request.slot < slot)
        });
        Ok(&self.records[..count])
    }

    fn accepts(&self, request: &Request) -> bool {
        accepts(self.requests(), request)
    }

    /// The enclosing checkpoint must be written under the current round
    /// lease and committed before the model can receive the appended result.
    pub(super) fn append(&mut self, prepared: Prepared) -> Result<(), &'static str> {
        if self.digest()? != prepared.previous || !self.accepts(&prepared.record.request) {
            return Err("obsolete or duplicate Chat Skill receipt");
        }
        self.records.push(prepared.record);
        Ok(())
    }
}

fn digest(value: &impl Serialize, error: &'static str) -> Result<[u8; 32], &'static str> {
    serde_json::to_vec(value)
        .map(|encoded| Sha256::digest(encoded).into())
        .map_err(|_| error)
}

fn accepts<'a>(prior: impl ExactSizeIterator<Item = &'a Request>, next: &Request) -> bool {
    prior.len() < MAX_RECORDS
        && next.valid()
        && prior.into_iter().all(|request| {
            request.slot < next.slot
                && request.ledger_id != next.ledger_id
                && request.item_id != next.item_id
                && request.call_id != next.call_id
        })
}

pub(super) enum Reopen {
    Ready(Runtime),
    Changed,
    Busy,
}

pub(super) struct Runtime {
    catalogue: skill::Catalogue,
    replay: Replay,
    previous: [u8; 32],
}

struct Replay {
    projection: Projection,
    completed: Vec<(Request, Receipt)>,
    bytes: usize,
}

pub(super) enum Effect {
    Skill(Prepared),
    Other(Request),
}

fn replay_error(message: &'static str) -> Error {
    Error::Protocol(message.into())
}

/// After authenticating the enclosing encrypted checkpoint, and after the
/// same room/Agent/actor checks as `prove`, re-open the package bytes afresh.
pub(super) async fn reopen(
    tx: &mut Tx<'_>,
    agent: i32,
    expected: &Binding,
    journal: &Journal,
) -> Result<Reopen, Error> {
    reopen_prefix(tx, agent, expected, journal, None).await
}

/// Reconstruct the catalogue and instructions as offered before a historical
/// physical slot. The ledger owner checks that exact request against them.
pub(super) async fn reopen_before(
    tx: &mut Tx<'_>,
    agent: i32,
    expected: &Binding,
    journal: &Journal,
    slot: u32,
) -> Result<Reopen, Error> {
    reopen_prefix(tx, agent, expected, journal, Some(slot)).await
}

async fn reopen_prefix(
    tx: &mut Tx<'_>,
    agent: i32,
    expected: &Binding,
    journal: &Journal,
    before: Option<u32>,
) -> Result<Reopen, Error> {
    if agent <= 0 || expected.agent != agent || &journal.binding != expected {
        return Ok(Reopen::Changed);
    }
    let catalogue = match admit(tx, agent).await? {
        skill::Admission::Catalogue(value) if value.witness() == &expected.witness => value,
        skill::Admission::Busy => return Ok(Reopen::Busy),
        _ => return Ok(Reopen::Changed),
    };
    let records = journal.records_before(before).map_err(replay_error)?;
    let replay = Replay::new(
        catalogue.packages().iter().map(|package| Manifest {
            id: package.code(),
            description: package.description(),
            eager: package.eager(),
        }),
        records,
        |id| files(&catalogue, id),
    )
    .map_err(replay_error)?;
    Ok(Reopen::Ready(Runtime {
        catalogue,
        replay,
        previous: journal.digest_prefix(records).map_err(replay_error)?,
    }))
}

fn files<'a>(catalogue: &'a skill::Catalogue, id: &str) -> Option<Vec<Resource<'a>>> {
    let package = catalogue.packages().iter().find(|item| item.code() == id)?;
    Some(
        package
            .resources()
            .iter()
            .map(|file| Resource {
                path: file.path(),
                text: file.text(),
                size: file.size(),
            })
            .collect(),
    )
}

fn tool_name(tool: &Value) -> Result<&str, &'static str> {
    tool.get("name")
        .and_then(Value::as_str)
        .filter(|name| token(name, 64))
        .ok_or("invalid mounted Chat tool definition")
}

fn joined(projection: &Projection, base: &[Value]) -> Result<Vec<Value>, &'static str> {
    let mut names = BTreeSet::new();
    for tool in base {
        let name = tool_name(tool)?;
        if owns_tool(name) || !names.insert(name) {
            return Err("colliding mounted Chat tool definition");
        }
    }
    let mut result = base.to_vec();
    result.extend(projection.tools());
    Ok(result)
}

impl Replay {
    fn new<'a>(
        manifests: impl IntoIterator<Item = Manifest<'a>>,
        records: &[Record],
        mut lookup: impl FnMut(&str) -> Option<Vec<Resource<'a>>>,
    ) -> Result<Self, &'static str> {
        if records.len() > MAX_RECORDS {
            return Err("Chat Skill journal exceeds its receipt bound");
        }
        let mut replay = Self {
            projection: Projection::new(manifests, &mut lookup)?,
            completed: Vec::new(),
            bytes: 0,
        };
        for record in records {
            let request = &record.request;
            let receipt = replay.invoke(request, &mut lookup)?;
            if !record.matches(&receipt) {
                return Err("Chat Skill receipt has changed");
            }
            replay.bytes += receipt.content.len();
            replay.completed.push((request.clone(), receipt));
        }
        Ok(replay)
    }

    fn invoke<'a>(
        &mut self,
        request: &Request,
        lookup: impl FnOnce(&str) -> Option<Vec<Resource<'a>>>,
    ) -> Result<Receipt, &'static str> {
        if !accepts(self.completed.iter().map(|(request, _)| request), request)
            || !owns_tool(&request.name)
            || !self
                .projection
                .tools()
                .iter()
                .any(|tool| tool_name(tool).ok() == Some(request.name.as_str()))
        {
            return Err("Chat Skill tool was not mounted for this receipt");
        }
        let receipt = self
            .projection
            .invoke(&request.name, &request.arguments, lookup)?;
        if self.bytes.saturating_add(receipt.content.len()) > MAX_REPLAY_BYTES {
            return Err("Chat Skill results exceed the replay budget");
        }
        Ok(receipt)
    }

    fn output(&self, request: &Request) -> Option<&Receipt> {
        self.completed
            .iter()
            .find_map(|(original, receipt)| (original == request).then_some(receipt))
    }

    fn prepare<'a>(
        &mut self,
        previous: [u8; 32],
        base: &[Value],
        request: Request,
        lookup: impl FnOnce(&str) -> Option<Vec<Resource<'a>>>,
    ) -> Result<Effect, &'static str> {
        if !request.valid()
            || !joined(&self.projection, base)?
                .iter()
                .any(|tool| tool_name(tool).ok() == Some(request.name.as_str()))
        {
            return Err("Chat tool was not mounted for this receipt");
        }
        if !owns_tool(&request.name) {
            return Ok(Effect::Other(request));
        }
        let receipt = self.invoke(&request, lookup)?;
        Ok(Effect::Skill(Prepared {
            previous,
            record: Record::new(request, &receipt),
        }))
    }
}

impl Runtime {
    pub(super) fn instructions(&self, base: &str) -> String {
        self.replay.projection.instructions(base)
    }

    /// Base definitions must be the same ones proven and actually mounted by
    /// the other domain owners. They are never filtered or rewritten here.
    pub(super) fn tools(&self, base: &[Value]) -> Result<Vec<Value>, &'static str> {
        joined(&self.replay.projection, base)
    }

    /// Only the reopened, committed journal makes this result available.
    pub(super) fn output(&self, request: &Request) -> Option<&Receipt> {
        self.replay.output(request)
    }

    /// Consuming the projection prevents use of uncommitted instruction state
    /// from a freshly loaded Skill while a checkpoint write is pending.
    pub(super) fn prepare(
        mut self,
        base: &[Value],
        request: Request,
    ) -> Result<Effect, &'static str> {
        let catalogue = &self.catalogue;
        self.replay
            .prepare(self.previous, base, request, |id| files(catalogue, id))
    }
}

#[cfg(test)]
#[path = "standalone_round_skills_tests.rs"]
mod tests;
