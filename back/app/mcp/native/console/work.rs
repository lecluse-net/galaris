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

    pub(crate) async fn resolve(
        tx: &mut Tx<'_>,
        context: &Context,
        key: &Encryption,
    ) -> Result<(Self, Vec<Definition>), InferenceError> {
        let deep = match context {
            Context::Work { claim, .. } if claim.driver == WorkDriver::ClaudeEmbedded => false,
            Context::Deep { key: Some(_), .. } => true,
            _ => return Err(DENIED),
        };
        let mut entries = Box::pin(execution_catalogue(tx, context, Some(key))).await?;
        if deep {
            entries.retain(|d| d.name == caps::FILE_CREATE.name || command(&d.name)
                || connected::Operation::from_name(&d.name).is_some() || if d.binding.ask {
                is_service_change(&d.name) || DirectoryRead::from_name(&d.name).is_some()
                    || d.name == caps::search::SEARCH_WEB.name
            } else {
                d.policy == EffectPolicy::Read
            });
        }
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
        if let Some(entry) = entries.iter_mut().find(|e| e.name == "llm_calls" && !e.binding.ask) {
            entry.description = "List visible call IDs between date_debut and date_fin inclusive. Use ISO timestamps with offsets or YYYY-MM-DD for whole UTC days.".into();
            for field in ["date_debut", "date_fin"] {
                entry.schema["properties"][field] = json!({"type":"string","anyOf":[{"format":"date"},{"format":"date-time"}]});
            }
        }
        for entry in entries.iter_mut().filter(|entry| !entry.binding.ask) {
            refine_input(&entry.name, &mut entry.schema);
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

    // The new CLI has no persisted session. Only insert the signed prefix,
    // leaving live CLI turns to the normal full-history verification.
    pub(crate) async fn restore_history(
        self,
        tx: &mut Tx<'_>,
        context: &Context,
        key: &Encryption,
        count: usize,
        body: &mut Map<String, Value>,
        entries: &[Definition],
    ) -> Result<(), InferenceError> {
        let receipts = verified(tx, context, key).await?;
        let prefix = receipts.get(..count).ok_or(DENIED)?;
        let messages = body.get_mut("messages").and_then(Value::as_array_mut).ok_or(DENIED)?;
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
    ) -> Result<(), InferenceError> {
        let (observed, entries) = Self::resolve(tx, context, key).await?;
        let receipts = verified(tx, context, key).await?;
        self.check_catalogue(observed, &receipts)?;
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

// Render the same advice on dispatch, history checks and resume. Preserve
// the sealed domain result, and never echo untrusted argument names or values.
pub(crate) fn text(receipt: &ToolReceipt, entries: &[Definition]) -> String {
    let content = &receipt.content;
    let call = &receipt.call;
    if receipt.rejected && call.tool_name == "file_create"
        && call.arguments.get("path").is_some_and(|path| path == "file://")
        && approval::is_invalid_message(&receipt.binding, content.as_str().unwrap_or_default())
    {
        return "Use file:// with a separate filename and nonempty UTF-8 text up to 2 MB. Omit document_format. Private files are immutable.".into();
    }
    if receipt.rejected && content == PROJECT_REJECTED && call.tool_name == "project_create"
        && !["project_id", "parent_id"].iter().any(|key| call.arguments.get(*key).is_some_and(|v| !v.is_null()))
    {
        return "Choose a writable project from project_catalog. Supply title and project_id, or title and a parent_id in that project.".into();
    }
    if receipt.rejected && matches!(content.as_str(), Some(
        INVALID_TOOL_ARGUMENTS | "Invalid directory arguments." | "Invalid Document request." | "Invalid tool arguments."
    ))
        && let Some(entry) = entries.iter().find(|e| e.name == call.tool_name)
    {
        return argument_hint(&entry.name, &entry.schema, &call.arguments);
    }
    content
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| content.to_string())
}

fn refine_input(name: &str, schema: &mut Value) {
    match name {
        "contact_create" => {
            // Keep the separate CardDAV branch and its exact account requirements.
            if let Some(local) = schema["anyOf"].as_array_mut().and_then(|branches|
                branches.iter_mut().find(|branch| branch["required"] == json!(["display_name"]))
            ) {
                local["anyOf"] = json!([
                    {"required":["email"],"properties":{"email":{"type":"string","minLength":1}}},
                    {"required":["coordinates"],"properties":{"coordinates":{"type":"object","anyOf":[
                        {"required":["phone_numbers"],"properties":{"phone_numbers":{"type":"array","minItems":1}}},
                        {"required":["postal_addresses"],"properties":{"postal_addresses":{"type":"array","minItems":1}}}
                    ]}}}
                ]);
            }
        }
        "project_create" => {
            schema["anyOf"] = json!([
                {"required":["project_id"],"properties":{"project_id":{"type":"integer"}}},
                {"required":["parent_id"],"properties":{"parent_id":{"type":"integer"}}}
            ]);
        }
        "calendar_create_event" => {
            schema["properties"]["calendar_id"]["description"] =
                json!("Use the exact ID of a writable calendar from calendar_list for the intended account. Never guess an ID.");
        }
        "file_list" => {
            schema["properties"]["uri"]["default"] = json!("galaris://");
            schema["properties"]["uri"]["description"] = json!("Omit for Galaris collections. To continue a page, reuse its exact uri and cursor.");
        }
        _ => {}
    }
}

fn argument_hint(name: &str, schema: &Value, arguments: &Map<String, Value>) -> String {
    if name == "contact_create" {
        if arguments.contains_key("service_code") {
            return "For CardDAV use the authorized service_code and address_book_connection_id, the provider contact_id and a complete vcard. Do not switch accounts.".into();
        }
        return "Use display_name and at least one known email, coordinates.phone_numbers (objects with number) or coordinates.postal_addresses. Never invent contact details. If none are available, ask for one.".into();
    }
    if name == "calendar_create_event" {
        return "Check calendar_list for the intended writable calendar_id on the same account. Supply summary, start and end in ISO 8601, with end after start. Do not guess IDs or switch calendars.".into();
    }
    if name == "file_list" {
        return "Supply uri with an authorized collection from file_schemes, such as galaris://work/ when available. Do not use a local path.".into();
    }
    if name == "file_search" {
        return "Use file:// or document://folders/ for a name, a returned Document folder for text, or the exact URI of a private text file for passages. Continue with the same uri, query and cursor.".into();
    }
    if name.starts_with("file_") && name != "file_create" && name != "file_schemes" {
        let field = if matches!(name, "file_copy" | "file_move" | "file_to_pdf") { "source" } else { "uri" };
        return format!("{name} needs an exact authorized {field} from File Sharing. Reuse the returned URI unchanged, never a filename or guessed URL. Check provider capabilities in file_schemes.");
    }
    if name.starts_with("service_") && arguments.contains_key("expected_version") {
        return format!("{name} rejected the request. Use the exact service_code and expected_version from a fresh authorized listing. Check the target account and required fields before retrying.");
    }
    if name == "llm_calls" {
        return "Use date_debut and date_fin in chronological order, as YYYY-MM-DD (UTC) or timestamps with offsets. Omit limit or use 1 to 100.".into();
    }
    if name == caps::PEER_MESSAGE.name {
        return "Use only an authorized recipient from the tool schema. For a peer, use agent:<ID> from agent_list with wait_for_reply=true. Never substitute a different recipient.".into();
    }
    if name == "work_get" {
        return "Use {} for this Work or pass only work_id with an exact visible galaris://work/<uuid> URI.".into();
    }
    let missing = schema["required"].as_array().into_iter().flatten()
        .filter_map(Value::as_str).filter(|key| !arguments.contains_key(*key))
        .take(8).collect::<Vec<_>>();
    if !missing.is_empty() {
        return format!("{name} needs these missing fields: {}. Supply them before retrying.", missing.join(", "));
    }
    if let Some(fields) = schema["properties"].as_object()
        && schema["additionalProperties"] == false
        && arguments.keys().any(|key| !fields.contains_key(key))
    {
        return format!("{name} received an unknown field. Remove fields outside its input schema and omit unused options.");
    }
    format!("{name} rejected the arguments. Check types, allowed values and resource references. Omit unused options and do not repeat the same call.")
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
    let proof = crate::app::work::inference::tool_effects::locked_tool_proof(tx, claim, *lease)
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
        let predecessor = checkpoint::resume_markers(&mut tx, claim.work_id, claim.attempt_id)
            .await?.and_then(|(_, from)| from);
        let (grant, entries) = match Grant::resolve(&mut tx, &context, key).await {
            Ok((_, entries)) if entries.is_empty() => {
                return if predecessor.is_some() { Err(DENIED) } else { Ok(None) };
            }
            Ok(pair) => pair,
            Err(InferenceError::Forbidden | InferenceError::Unavailable(_)) if predecessor.is_none() => return Ok(None),
            Err(error) => return Err(error),
        };
        let restored = if let Some(previous) = predecessor {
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

#[test]
fn claude_creation_inputs_keep_alternatives_and_reject_missing_destinations() {
    let mut schema = contact::schema(contact::Tool::Create);
    refine_input("contact_create", &mut schema);
    let validator = jsonschema::validator_for(&schema).unwrap();
    assert!(!validator.is_valid(&json!({"display_name":"Example"})));
    assert!(!validator.is_valid(&json!({"display_name":"Example","coordinates":{"phone_numbers":[]}})));
    assert!(validator.is_valid(&json!({"display_name":"Example","email":"a@example.org"})));
    assert!(validator.is_valid(&json!({"display_name":"Example","coordinates":{"phone_numbers":[{"number":"12345"}]}})));
    assert!(validator.is_valid(&json!({"display_name":"Example","coordinates":{"postal_addresses":[{"city":"Example"}]}})));
    assert!(validator.is_valid(&json!({"service_code":"synthetic","address_book_connection_id":1,
        "contact_id":"provider-locator","vcard":"BEGIN:VCARD\nEND:VCARD"})));
    let tool = caps::PROJECT.iter().find(|t| t.name == "project_create").unwrap();
    let mut schema = project::managed_definition(tool)["inputSchema"].take();
    refine_input(tool.name, &mut schema);
    let validator = jsonschema::validator_for(&schema).unwrap();
    assert!(!validator.is_valid(&json!({"title":"Example","project_id":null})));
    assert!(validator.is_valid(&json!({"title":"Example","project_id":1})));
    assert!(validator.is_valid(&json!({"title":"Example","parent_id":1})));
}
