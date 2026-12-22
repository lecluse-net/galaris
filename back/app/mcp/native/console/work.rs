//! Native tools mounted on the private SDK transport for one live Work.
//! No tool name, account, permission, or operation ID comes from the SDK.
use super::*;
use crate::app::{
    harness::contracts::{AIMessage, InferenceRequest},
    llm::embedded_limit::tool_call_limit,
    work::execution::{self, WaitingTool, checkpoint},
};
use serde_json::Map;
use sqlx::PgPool;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

mod decision;
mod dispatch;
pub(crate) use decision::CatalogueChange;
mod journal;
pub(crate) use journal::{attest, complete};
const STORAGE: InferenceError = InferenceError::Storage;

#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) enum WorkTool {
    Status,
    Command(Operation),
    Native(String),
}

impl WorkTool {
    pub(crate) fn from_name(name: &str) -> Option<Self> {
        if name.is_empty() || name.len() > 64 ||
            !name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-')) {
            return None;
        }
        Some(if name == caps::console::STATUS.name {
            Self::Status
        } else if let Some(op) = Operation::from_name(name) {
            Self::Command(op)
        } else {
            Self::Native(name.to_owned())
        })
    }

    pub(crate) fn from_wire_name(name: &str) -> Option<Self> {
        Self::from_name(name.strip_prefix("mcp__galaris__")?)
    }

    pub(crate) fn name(&self) -> &str {
        match self {
            Self::Status => caps::console::STATUS.name,
            Self::Command(operation) => operation.tool().name,
            Self::Native(name) => name,
        }
    }

    pub(crate) fn wire_name(&self) -> String {
        format!("mcp__galaris__{}", self.name())
    }

    pub(crate) fn canonicalize(&self, entry: &mut Value) {
        let (tool, schema) = match self {
            Self::Native(_) => return, // Rebuilt from the authenticated catalogue by resolve_model.
            Self::Status => (&caps::console::STATUS, json!({"type":"object","properties":{},"additionalProperties":false})),
            Self::Command(op) => (op.tool(), op.schema()),
        };
        entry["description"] = json!(tool.description);
        entry["input_schema"] = schema;
    }

    pub(crate) fn valid_arguments(&self, args: &Value) -> bool {
        match self {
            Self::Native(_) => args.is_object(),
            Self::Status => args.as_object().is_some_and(Map::is_empty),
            Self::Command(op) => CommandRequest::parse(*op, args).is_ok(),
        }
    }
}

/// A signed credential carries only the authorized names and a commitment to
/// their exact bindings. Do not silently downgrade an Ask operation to Enabled.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Grant {
    names: [u8; 32],
    fingerprint: [u8; 32],
    limit: u32,
}

impl Grant {
    #[cfg(test)]
    pub(crate) fn only(tool: WorkTool) -> Self {
        Self {
            names: Self::names_digest([tool.name()]),
            fingerprint: [7; 32],
            limit: 1,
        }
    }

    fn names_digest<'a>(names: impl IntoIterator<Item = &'a str>) -> [u8; 32] {
        let mut hash = Sha256::new();
        for name in names {
            hash.update(name.as_bytes());
            hash.update([0]);
        }
        hash.finalize().into()
    }

    pub(crate) fn matches_names<'a>(self, names: impl IntoIterator<Item = &'a str>) -> bool {
        self.names == Self::names_digest(names)
    }

    async fn resolve(
        tx: &mut Tx<'_>,
        context: &Context,
        key: &Encryption,
    ) -> Result<(Self, Vec<Definition>), InferenceError> {
        let (claim, _) = context.work()?;
        if claim.driver != WorkDriver::ClaudeEmbedded {
            return Err(DENIED);
        }
        let mut entries = Box::pin(execution_catalogue(tx, context, Some(key))).await?;
        // Only the owning Goal or Process can admit a human question. Its
        // receipt must go through the worker's durable input handoff.
        entries.retain(|entry| match entry.name.as_str() {
            "chat_screenshot" => false,
            "goal_ask_referrer" | "process_activity_question" => !entry.binding.ask,
            _ => WorkTool::from_name(&entry.name).is_some(),
        });
        if entries.iter().any(|entry| entry.name == caps::console::STATUS.name || command(&entry.name)) {
            match authority(tx, context).await {
                Ok(_) => (),
                Err(InferenceError::Forbidden | InferenceError::Unavailable(_)) => {
                    entries.retain(|entry| entry.name != caps::console::STATUS.name && !command(&entry.name));
                }
                Err(error) => return Err(error),
            }
        }
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        if entries.windows(2).any(|pair| pair[0].name == pair[1].name) {
            return Err(DENIED);
        }
        let names = Self::names_digest(entries.iter().map(|d| d.name.as_str()));
        let encoded = serde_json::to_vec(
            &entries
                .iter()
                .map(|entry| (&entry.binding, &entry.description, &entry.schema, entry.policy))
                .collect::<Vec<_>>(),
        )
        .map_err(|_| STORAGE)?;
        let fingerprint = key.authenticate(b"galaris:work-tools:v2", &encoded);
        let limit = tool_call_limit(tx).await.map_err(|_| STORAGE)?;
        Ok((
            Self {
                names,
                fingerprint,
                limit,
            },
            entries,
        ))
    }

    pub(crate) async fn recheck(
        self,
        tx: &mut Tx<'_>,
        context: &Context,
        key: &Encryption,
    ) -> Result<Vec<Definition>, InferenceError> {
        let (observed, entries) = Self::resolve(tx, context, key).await?;
        if observed != self {
            let history = verified(tx, context, key).await?;
            self.check_catalogue(observed, &history)?;
        }
        Ok(entries)
    }

    pub(crate) async fn verify_history(
        self,
        tx: &mut Tx<'_>,
        context: &Context,
        key: &Encryption,
        history: &[Exchange],
    ) -> Result<(), InferenceError> {
        let (observed, entries) = Self::resolve(tx, context, key).await?;
        let receipts = verified(tx, context, key).await?;
        self.check_catalogue(observed, &receipts)?;
        if history.len() != receipts.len()
            || history
                .iter()
                .zip(receipts.iter())
                .any(|(exchange, receipt)| {
                    let removed = receipt.rejected
                        && receipt.approval.is_some()
                        && receipt.catalogue_change.is_some();
                    (!removed
                        && !entries
                            .iter()
                            .any(|entry| entry.name == exchange.tool.name()))
                        || exchange.id != receipt.call.tool_call_id
                        || exchange.tool.name() != receipt.call.tool_name
                        || exchange.input != receipt.call.arguments
                        || exchange.rejected != receipt.rejected
                        || exchange.content != text(&receipt.content)
                })
        {
            return Err(DENIED);
        }
        Ok(())
    }
}

fn text(content: &Value) -> String {
    content
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| content.to_string())
}

pub(crate) struct Exchange {
    pub id: String,
    pub tool: WorkTool,
    pub input: Map<String, Value>,
    pub content: String,
    pub rejected: bool,
}

async fn verified(
    tx: &mut Tx<'_>,
    context: &Context,
    key: &Encryption,
) -> Result<Vec<ToolReceipt>, InferenceError> {
    let (claim, lease) = context.work()?;
    let proof = crate::app::work::inference::tool_effects::locked_tool_proof(tx, claim, *lease)
        .await?;
    match proof {
        None => Ok(Vec::new()),
        Some(proof) => execution::verified_tools(tx, claim, context, &proof, key).await,
    }
}

pub(crate) struct WorkTools {
    pool: PgPool,
    key: Arc<Encryption>,
    claim: WorkClaim,
    lease: Uuid,
    attempt: Uuid,
    grant: Grant,
    entries: Vec<Definition>,
    cancellation: CancellationToken,
    parent: Arc<crate::app::llm::store::Claim>,
    request: InferenceRequest,
}

impl WorkTools {
    pub(crate) async fn open(
        pool: &PgPool,
        key: &Arc<Encryption>,
        claim: &WorkClaim,
        lease: Uuid,
        attempt: Uuid,
        cancellation: CancellationToken,
        parent: Arc<crate::app::llm::store::Claim>,
        request: InferenceRequest,
    ) -> Result<Option<Self>, InferenceError> {
        let context = Context::Work {
            claim: claim.clone(),
            lease_token: lease,
        };
        let mut tx = pool.begin().await.map_err(|_| STORAGE)?;
        let (grant, entries) = match Grant::resolve(&mut tx, &context, key).await {
            Ok((_, entries)) if entries.is_empty() => return Ok(None),
            Ok(pair) => pair,
            Err(InferenceError::Forbidden | InferenceError::Unavailable(_)) => return Ok(None),
            Err(error) => return Err(error),
        };
        tx.commit().await.map_err(|_| STORAGE)?;
        Ok(Some(Self {
            pool: pool.clone(),
            key: key.clone(),
            claim: claim.clone(),
            lease,
            attempt,
            grant,
            entries,
            cancellation,
            parent,
            request,
        }))
    }

    pub(crate) fn definitions(&self) -> impl Iterator<Item = &Definition> {
        self.entries.iter()
    }

    pub(crate) fn grant(&self) -> Grant {
        self.grant
    }

    pub(crate) fn permits(&self, request: &InferenceRequest) -> bool {
        self.claim.permits(request)
    }

    pub(crate) fn request_limit(&self) -> u32 {
        self.claim.request_limit.unwrap_or(200)
    }
}

pub(in crate::app::mcp::native) async fn verify_status(
    tx: &mut Tx<'_>,
    context: &Context,
    binding: &Binding,
    call: &EffectCall,
) -> Result<(), InferenceError> {
    let (claim, _) = context.work()?;
    authority(tx, context).await?;
    let (service, connection, hash) = caps::console::binding(tx, claim.agent_id).await?;
    caps::require_enabled(tx, service, connection, &caps::console::STATUS).await?;
    if claim.driver != WorkDriver::ClaudeEmbedded
        || binding.name != caps::console::STATUS.name
        || binding.ask
        || binding.agent != claim.agent_id
        || binding.run != claim.run_id
        || binding.connection != Some(connection)
        || binding.service != Some(service)
        || binding.context_hash != Some(hash)
        || call.tool_name != binding.name
        || call.policy != EffectPolicy::Read
        || !call.arguments.is_empty()
    {
        return Err(DENIED);
    }
    Ok(())
}
