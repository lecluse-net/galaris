//! Documentation search for an already admitted physical Chat tool call.
//!
//! The worker owns the intent journal, lease, exact Service binding and
//! encryption of its checkpoint. This module owns only the corpus, the
//! documentation result and the proofs needed to reopen that result.

use std::{future::Future, sync::Arc};

use galaris_database::{Error as DatabaseError, Postgres, Transaction};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::{
    Corpus,
    agent_search::{
        self, AgentSearch, AgentSearchError, Grant, PreparedAgentSearch, SearchAuthority,
    },
};

const VERSION: &str = "chat-documentation-search/v1";

#[cfg(test)]
#[path = "chat_search_tests.rs"]
mod tests;

/// Read from the live Conversation and its actual provider receipt, never
/// from the model's tool arguments. The request fingerprint covers the whole
/// sealed tool call (ledger ID, item/call IDs, tool name and raw arguments).
/// The authority fingerprint covers the caller's exact offered Service binding.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Invocation {
    pub agent: i32,
    pub requester: i32,
    pub room: String,
    pub round: String,
    pub slot: u8,
    pub request: [u8; 32],
    pub authority: [u8; 32],
}

#[derive(Debug)]
pub enum Error {
    InvalidInvocation,
    InvalidArguments,
    UnverifiableReceipt,
    Search(AgentSearchError),
}

impl std::fmt::Display for Error {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidInvocation => out.write_str("The Documentation call scope is invalid."),
            Self::InvalidArguments => {
                out.write_str("The Documentation search arguments are invalid.")
            }
            Self::UnverifiableReceipt => {
                out.write_str("The Documentation search receipt is unavailable or changed.")
            }
            Self::Search(error) => std::fmt::Display::fmt(error, out),
        }
    }
}

impl std::error::Error for Error {}

impl From<AgentSearchError> for Error {
    fn from(error: AgentSearchError) -> Self {
        Self::Search(error)
    }
}

fn fingerprint<T: Serialize>(kind: &str, value: &T) -> Result<[u8; 32], Error> {
    let bytes = serde_json::to_vec(value).map_err(|_| Error::UnverifiableReceipt)?;
    let mut digest = Sha256::new();
    digest.update(VERSION.as_bytes());
    digest.update([0]);
    digest.update(kind.as_bytes());
    digest.update([0]);
    digest.update(bytes);
    Ok(digest.finalize().into())
}

fn canonical_uuid(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(index, ch)| {
            if matches!(index, 8 | 13 | 18 | 23) {
                ch == b'-'
            } else {
                ch.is_ascii_digit() || matches!(ch, b'a'..=b'f')
            }
        })
}

/// The worker may persist this proof as Started before calling the external
/// embedding port. A Started proof without a receipt never authorizes a
/// second physical request.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Intent {
    call: [u8; 32],
    arguments: [u8; 32],
    revision: String,
    build: String,
}

pub struct Planned {
    invocation: Invocation,
    intent: Intent,
    corpus: Arc<Corpus>,
    args: AgentSearch,
}

impl Planned {
    pub fn intent(&self) -> &Intent {
        &self.intent
    }
}

/// The transport supplies the one immutable corpus used by its catalogue
/// cache. This does not read the file system, the index, or the provider.
pub fn plan(
    invocation: Invocation,
    arguments: &Value,
    corpus: Arc<Corpus>,
) -> Result<Planned, Error> {
    if invocation.agent <= 0
        || invocation.requester <= 0
        || !canonical_uuid(&invocation.room)
        || !canonical_uuid(&invocation.round)
    {
        return Err(Error::InvalidInvocation);
    }
    let args: AgentSearch =
        serde_json::from_value(arguments.clone()).map_err(|_| Error::InvalidArguments)?;
    agent_search::validate(&args)?;
    let intent = Intent {
        call: fingerprint("invocation", &invocation)?,
        arguments: fingerprint("arguments", arguments)?,
        revision: corpus.revision.clone(),
        build: corpus.build_version.clone(),
    };
    Ok(Planned {
        invocation,
        intent,
        corpus,
        args,
    })
}

/// A pending search, not a result or a replay token. It contains the vector
/// only in memory and is intentionally not serializable.
pub struct Prepared {
    intent: Intent,
    corpus: Arc<Corpus>,
    search: PreparedAgentSearch,
}

/// Consume the admitted intent outside the worker's transaction. The first
/// callback must finish its separate short authorization transaction before
/// reporting its decision; only then can the embedding callback be called.
pub async fn prepare<A, E, ProviderError>(
    plan: Planned,
    authorize: impl FnOnce(i32) -> A,
    embed: impl FnOnce(String) -> E,
) -> Result<Prepared, Error>
where
    A: Future<Output = Result<Grant, DatabaseError>>,
    E: Future<Output = Result<Option<(String, Vec<f32>)>, ProviderError>>,
{
    let search =
        agent_search::prepare_agent_search(plan.invocation.agent, plan.args, authorize, embed)
            .await?;
    Ok(Prepared {
        intent: plan.intent,
        corpus: plan.corpus,
        search,
    })
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Receipt {
    version: String,
    intent: Intent,
    // The existing opaque index identity, not a URL, credential or vector.
    semantic_key: Option<String>,
    proof: [u8; 32],
    result: Value,
}

impl Receipt {
    pub fn result(&self) -> &Value {
        &self.result
    }
}

/// Rank the locally authorized corpus and recheck both live grants in the
/// transaction used by the worker to seal this result. No HTTP runs here.
pub async fn finish(
    tx: &mut Transaction<'_, Postgres>,
    expected: &Intent,
    prepared: Prepared,
    authority: &impl SearchAuthority,
) -> Result<Receipt, Error> {
    if &prepared.intent != expected {
        return Err(Error::UnverifiableReceipt);
    }
    let semantic_key = prepared.search.semantic_key().map(str::to_owned);
    let result =
        agent_search::finish_agent_search(tx, &prepared.corpus, prepared.search, authority).await?;
    let result = serde_json::to_value(result).map_err(|_| Error::UnverifiableReceipt)?;
    seal(prepared.intent, semantic_key, result)
}

fn seal(intent: Intent, semantic_key: Option<String>, result: Value) -> Result<Receipt, Error> {
    let proof = fingerprint("result", &(&intent, &semantic_key, &result))?;
    Ok(Receipt {
        version: VERSION.into(),
        intent,
        semantic_key,
        proof,
        result,
    })
}

fn matches(plan: &Planned, receipt: &Receipt) -> Result<bool, Error> {
    if receipt.version != VERSION
        || receipt.intent != plan.intent
        || receipt.result["corpus_revision"] != plan.intent.revision
        || receipt.result["build_version"] != plan.intent.build
        || !matches!(receipt.result["mode"].as_str(), Some("lexical" | "hybrid"))
        || receipt.result["mode"] == "hybrid" && receipt.semantic_key.is_none()
        || !receipt.result["hits"]
            .as_array()
            .is_some_and(|hits| hits.len() <= plan.args.limit as usize)
    {
        return Ok(false);
    }
    let proof = fingerprint(
        "result",
        &(&receipt.intent, &receipt.semantic_key, &receipt.result),
    )?;
    Ok(receipt.proof == proof)
}

/// Reauthorize an existing observation, not today's ranked sources. Never
/// looks up an embedding model again or calls the index/network. If the
/// packaged corpus changed, the exact old receipt fails closed; the caller
/// must not substitute a new search for a committed tool result.
pub async fn reopen<'a>(
    tx: &mut Transaction<'_, Postgres>,
    plan: &Planned,
    receipt: &'a Receipt,
    authority: &impl SearchAuthority,
) -> Result<&'a Value, Error> {
    if !matches(plan, receipt)? {
        return Err(Error::UnverifiableReceipt);
    }
    agent_search::require(authority.revalidate(tx, plan.invocation.agent).await)?;
    Ok(receipt.result())
}
