//! Native tools mounted on the private SDK transport for one live Work.
//! No tool name, account, permission, or operation ID comes from the SDK.
use super::*;
use crate::app::{
    inference::contracts::{AIMessage, InferenceRequest},
    inference::embedded_limit::tool_call_limit,
    mcp::execution_port::work::execution::{self, WaitingTool, checkpoint},
};
use serde_json::Map;
use sqlx::PgPool;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

mod decision;
mod dispatch;
pub(crate) use decision::CatalogueChange;
mod journal;
pub(crate) use journal::{attest, complete, proposal_arguments};
const STORAGE: InferenceError = InferenceError::Storage;

#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) enum WorkTool {
    Status,
    Command(Operation),
    Native(String),
}

impl WorkTool {
    pub(crate) fn from_name(name: &str) -> Option<Self> {
        if name.is_empty() ||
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

    #[cfg(test)]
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
            Self::Command(op) => {
                let Some(mut args) = args.as_object().cloned() else { return false };
                crate::app::mcp::arguments::normalize(&op.schema(), &mut args);
                CommandRequest::parse(*op, &Value::Object(args)).is_ok()
            }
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

    pub(crate) async fn resolve(
        tx: &mut Tx<'_>,
        context: &Context,
        key: &Encryption,
    ) -> Result<(Self, Vec<Definition>), InferenceError> {
        Self::resolve_in(None, tx, context, key).await
    }

    async fn resolve_in(
        pool: Option<&PgPool>,
        tx: &mut Tx<'_>,
        context: &Context,
        key: &Encryption,
    ) -> Result<(Self, Vec<Definition>), InferenceError> {
        let deep = match context {
            Context::Work { claim, .. } if claim.driver == WorkDriver::ClaudeEmbedded => false,
            Context::Deep { key: Some(_), .. } => true,
            _ => return Err(DENIED),
        };
        let tools = pool.map(|pool| crate::app::mcp::execution_port::execution::catalogue::service(pool, context));
        let mut entries = Box::pin(execution_catalogue(tools, tx, context, Some(key))).await?;
        if deep {
            entries.retain(|d| d.name == caps::FILE_CREATE.name || command(&d.name)
                || connected::Operation::from_name(&d.name).is_some() || if d.binding.ask {
                is_service_change(&d.name) || DirectoryRead::from_name(&d.name).is_some()
                    || d.name == caps::search::SEARCH_WEB.name
            } else {
                d.policy == EffectPolicy::Read
            });
        }
        // Human questions use the worker's durable input handoff.
        entries.retain(|entry| match entry.name.as_str() {
            "chat_screenshot" => false,
            crate::app::messenger::questions::TOOL | "goal_ask_referrer" | "process_activity_question" => !entry.binding.ask,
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
        if let Some(entry) = entries.iter_mut().find(|e| e.name == "llm_calls" && !e.binding.ask) {
            entry.description = "List visible call IDs between date_debut and date_fin inclusive. Use ISO timestamps with offsets or YYYY-MM-DD for whole UTC days.".into();
            for field in ["date_debut", "date_fin"] {
                entry.schema["properties"][field] = json!({"type":"string","anyOf":[{"format":"date"},{"format":"date-time"}]});
            }
        }
        if let Some(entry) = entries.iter_mut().find(|e| e.name == "file_list" && !e.binding.ask) {
            entry.schema["properties"]["uri"]["default"] = json!("galaris://");
            entry.schema["properties"]["uri"]["description"] = json!("Omit for Galaris collections. To continue a page, reuse its exact uri and cursor.");
        }
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        if entries.windows(2).any(|pair| pair[0].name == pair[1].name) {
            return Err(DENIED);
        }
        let names = Self::names_digest(entries.iter().map(|d| d.name.as_str()));
        let encoded = serde_json::to_vec(
            &entries
                .iter()
                .map(|entry| {
                    // The task preview is live agent data. Bind the declaration
                    // here and check the actual preview before each provider IO.
                    let description = if entry.name == "project_list" && !entry.binding.ask {
                        caps::PROJECT.iter().find(|t| t.name == entry.name)
                            .map_or(entry.description.as_str(), |t| t.description)
                    } else {
                        entry.description.as_str()
                    };
                    (&entry.binding, description, &entry.schema, entry.policy)
                })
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

    // Expand live MCP results before translation or token counting. A resumed
    // CLI also needs the signed prefix missing from its new session.
    pub(crate) async fn restore_history(
        self,
        tx: &mut Tx<'_>,
        context: &Context,
        key: &Encryption,
        restored: Option<usize>,
        body: &mut Map<String, Value>,
        entries: &[Definition],
    ) -> Result<(), InferenceError> {
        let receipts = verified(tx, context, key).await?;
        let messages = body.get_mut("messages").and_then(Value::as_array_mut).ok_or(DENIED)?;
        let mut live = receipts.iter().skip(restored.unwrap_or_default());
        for message in messages.iter_mut().filter(|m| m["role"] == "user") {
            for block in message["content"].as_array_mut().into_iter().flatten()
                .filter(|b| b["type"] == "tool_result")
            {
                let receipt = live.next().ok_or(DENIED)?;
                let reference = result_reference(key, receipt);
                let content = &block["content"];
                let supplied = content.as_str().or_else(|| content[0]["text"].as_str());
                if block["tool_use_id"] == receipt.call.tool_call_id
                    && supplied.is_some_and(|s| s == reference)
                {
                    block["content"] = json!([{"type":"text","text":text(receipt, entries)}]);
                }
            }
        }
        let Some(count) = restored else { return Ok(()) };
        let prefix = receipts.get(..count).ok_or(DENIED)?;
        let at = messages.iter().take_while(|m| m["role"] == "user").count();
        if at == 0 || prefix.is_empty() {
            return Err(DENIED);
        }
        messages.splice(at..at, prefix.iter().flat_map(|receipt| {
            let call = &receipt.call;
            [
                json!({"role":"assistant","content":[{"type":"tool_use","id":call.tool_call_id,
                    "name":format!("mcp__galaris__{}",call.tool_name),"input":call.arguments}]}),
                json!({"role":"user","content":[{"type":"tool_result","tool_use_id":call.tool_call_id,
                    "content":text(receipt, entries),"is_error":receipt.rejected}]}),
            ]
        }));
        Ok(())
    }

    pub(crate) async fn verify_history(
        self,
        tx: &mut Tx<'_>,
        context: &Context,
        key: &Encryption,
        history: &[Exchange],
        body: &Map<String, Value>,
        restored: Option<usize>,
    ) -> Result<(), InferenceError> {
        let (observed, entries) = Self::resolve(tx, context, key).await?;
        let receipts = verified(tx, context, key).await?;
        // The new SDK session starts with a freshly resolved grant. Earlier
        // decisions belong to its predecessor. Still verify every receipt
        // and every exchange, including the restored prefix.
        let live = receipts.get(restored.unwrap_or_default()..).ok_or(DENIED)?;
        self.check_catalogue(observed, live)?;
        if let Some(project) = entries.iter().find(|entry| entry.name == "project_list" && !entry.binding.ask)
            && !body.get("tools").and_then(Value::as_array).is_some_and(|tools| {
                tools.iter().any(|tool| tool["name"] == "mcp__galaris__project_list"
                    && tool["description"] == project.description)
            })
        {
            return Err(DENIED);
        }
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
                        || !exchange.matches_input(context, key, &receipt.call, &entries)
                        || exchange.rejected != receipt.rejected
                        || exchange.content != text(receipt, &entries)
                })
        {
            return Err(DENIED);
        }
        Ok(())
    }
}

// The CLI can replace large MCP responses with a local file preview. Give
// it only a handle to the committed operation. The provider receives the
// verified result and the full history still has to match before any IO.
pub(crate) fn result_reference(key: &Encryption, receipt: &ToolReceipt) -> String {
    let tag = key.authenticate(b"galaris:work-result:v1", receipt.call.operation_id.as_bytes());
    format!("galaris-result-{}", hex::encode(tag))
}

// Render the same advice on dispatch, history checks and resume. Preserve
// the sealed domain result, and never echo untrusted argument names or values.
pub(crate) fn text(receipt: &ToolReceipt, entries: &[Definition]) -> String {
    let schema = entries.iter().find(|entry| entry.name == receipt.call.tool_name).map(|d| &d.schema);
    receipt.model_text(schema)
}

// Keep the signed provider arguments intact. The query and its replay use
// the same inclusive bounds at PostgreSQL's microsecond precision.
pub(in crate::app::mcp::native) fn inspection_input(context: &Context, call: &EffectCall) -> Value {
    let mut args = Value::Object(call.arguments.clone());
    if call.tool_name == "llm_calls"
        && matches!(context, Context::Work { claim, .. } if claim.driver == WorkDriver::ClaudeEmbedded)
    {
        for (field, time) in [("date_debut", "00:00:00"), ("date_fin", "23:59:59.999999")] {
            if let Some(date) = args[field].as_str()
                && date.len() == 10 && date.parse::<chrono::NaiveDate>().is_ok()
            {
                args[field] = json!(format!("{date}T{time}Z"));
            }
        }
    }
    args
}

pub(crate) struct Exchange {
    pub id: String,
    pub tool: WorkTool,
    pub input: Map<String, Value>,
    pub content: String,
    pub rejected: bool,
}

impl Exchange {
    fn matches_input(
        &self, context: &Context, key: &Encryption, call: &EffectCall, entries: &[Definition],
    ) -> bool {
        if self.input == call.arguments {
            return true;
        }
        // The CLI retains the original JSON. Restored prefixes use the
        // canonical input from the encrypted receipt. A removed Work tool
        // may no longer be present in the current catalogue.
        let work = matches!(context, Context::Work { .. });
        let Some(entry) = entries.iter().find(|d| d.name == call.tool_name) else {
            return work && journal::proposed(key, call, &self.input);
        };
        let mut typed = self.input.clone();
        crate::app::mcp::arguments::normalize(&entry.schema, &mut typed);
        typed == call.arguments && (!work || journal::proposed(key, call, &typed)
            || journal::proposed(key, call, &self.input))
    }
}

async fn verified(
    tx: &mut Tx<'_>,
    context: &Context,
    key: &Encryption,
) -> Result<Vec<ToolReceipt>, InferenceError> {
    if let Context::Deep { claim, .. } = context {
        return crate::app::conversation::deep_tools::native::receipts(tx, key, claim, context).await;
    }
    let (claim, lease) = context.work()?;
    let proof = crate::app::mcp::execution_port::work::inference::tool_effects::locked_tool_proof(tx, claim, *lease)
        .await?;
    match proof {
        None => Ok(Vec::new()),
        Some(proof) => {
            let check: futures_util::future::BoxFuture<'_, _> =
                Box::pin(execution::verified_tools(tx, claim, context, &proof, key));
            check.await
        }
    }
}

pub(crate) struct WorkTools {
    pool: PgPool,
    key: Arc<Encryption>,
    claim: WorkClaim,
    lease: Uuid,
    attempt: Uuid,
    grant: Grant,
    pub(crate) restored: Option<usize>,
    entries: Vec<Definition>,
    cancellation: CancellationToken,
    parent: Arc<crate::app::inference::store::Claim>,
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
        parent: Arc<crate::app::inference::store::Claim>,
        request: InferenceRequest,
    ) -> Result<Option<Self>, InferenceError> {
        let context = Context::Work {
            claim: claim.clone(),
            lease_token: lease,
        };
        let mut tx = pool.begin().await.map_err(|_| STORAGE)?;
        let predecessor = checkpoint::resume_markers(&mut tx, claim.work_id, claim.attempt_id)
            .await?.and_then(|(_, from)| from);
        let question=crate::app::work::questions::sdk(&mut tx,claim.attempt_id,lease).await.map_err(|_|STORAGE)?;
        let restoring=question.is_some() || predecessor.is_some();
        let (grant, entries) = match Grant::resolve_in(Some(pool), &mut tx, &context, key).await {
            Ok((_, entries)) if entries.is_empty() => {
                return if restoring { Err(DENIED) } else { Ok(None) };
            }
            Ok(pair) => pair,
            Err(InferenceError::Forbidden | InferenceError::Unavailable(_)) if !restoring => return Ok(None),
            Err(error) => return Err(error),
        };
        let restored = if let Some((id,sealed))=question {
            // The old SDK process has exited. Rebuild only the attested exchanges
            // and finish the reserved effect before the new gateway can run.
            execution::check_in_flight_in(&mut tx,parent.lease.inference_id,&request,&parent.authority).await?;
            let (call,binding):(EffectCall,Binding)=serde_json::from_str(&key.decrypt(&sealed).map_err(|_|DENIED)?)
                .map_err(|_|DENIED)?;
            if call.operation_id!=id || call.tool_name!=crate::app::messenger::questions::TOOL {
                return Err(DENIED);
            }
            let mut receipts=Box::pin(verified(&mut tx,&context,key)).await?;
            let content=crate::app::work::questions::take(&mut tx,claim.attempt_id,id).await
                .map_err(|_|STORAGE)?.ok_or(DENIED)?;
            Box::pin(crate::app::mcp::native::verify(&mut tx,&context,&binding,&call)).await?;
            tool_effects::finish(&mut tx,claim,&call,&binding,&content).await?;
            let receipt=ToolReceipt {call,binding,content,rejected:false,approval:None,
                catalogue_change:None,observed_references:None,memory_query:None,attachment:None};
            Box::pin(receipt.verify(&mut tx,&context,key)).await?;
            complete(&mut tx,&receipt.call,false).await?;
            receipts.push(receipt);
            checkpoint::save_tools(&mut tx,claim,lease,&receipts,key, |_| Ok(None)).await?;
            Some(receipts.len())
        } else if let Some(previous) = predecessor {
            let proof = checkpoint::recovery_proof(&mut tx, claim, lease, previous, claim.run_id, true)
                .await?.ok_or(DENIED)?;
            let receipts = checkpoint::open_tools(
                &mut tx, claim.work_id, previous, claim.run_id, &proof, key,
            ).await?;
            for receipt in receipts.iter() {
                Box::pin(receipt.verify(&mut tx, &context, key)).await?;
            }
            checkpoint::save_tools(&mut tx, claim, lease, &receipts, key, |_| Ok(None)).await?;
            Some(receipts.len())
        } else {
            None
        };
        tx.commit().await.map_err(|_| STORAGE)?;
        Ok(Some(Self {
            restored,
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

#[cfg(test)]
include!("../../tests/native/console/work/cases.rs");
