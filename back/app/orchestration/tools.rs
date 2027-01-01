//! One catalogue per physical model call. Provider turns cannot grant a tool,
//! change a binding or supply their own successful effect receipt.
use crate::app::{
    inference::rig::ToolTurn,
    mcp::native::{self, Binding, Context, Definition, Outcome},
    orchestration::checkpoint::effects::{EffectCall, EffectJournal, EffectPolicy, Receipt},
    orchestration::checkpoint::{Checkpoint, RigCheckpoint, RigProgress},
    orchestration::work::execution::checkpoint::{self, Kind},
};
use crate::{
    app::{
        conversation,
        inference::{
            contracts::{AIResult, InferenceError, InferenceOrigin, InferenceRequest, Output},
            facade::InferenceFacade,
            model_admission::AdmissionError,
            store::{Claim, ExecutionControl, InferenceStore, StoreError},
            worker::{CallScope, WORKER_INTERVAL, check_origin, control_failure},
        },
        orchestration::work,
    },
    core::crypto::Encryption,
};
use serde_json::Value;
use serde_json::json;
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use sqlx::{Postgres, Transaction};
use std::{sync::Arc, time::Duration};
use tokio::time::MissedTickBehavior;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

pub(crate) mod embedded;
mod incident;

type Tx<'a> = Transaction<'a, Postgres>;
async fn allowance(tx: &mut Tx<'_>, request: &Value) -> Result<usize, InferenceError> {
    match request.get("native_tool_limit") {
        Some(limit) => limit
            .as_u64()
            .filter(|n| (1..=5_000).contains(n))
            .map(|n| n as usize)
            .ok_or(InferenceError::Forbidden),
        None => crate::app::inference::embedded_limit::tool_call_limit(tx)
            .await
            .map(|n| n as usize)
            .map_err(|_| InferenceError::Storage),
    }
}

use crate::app::mcp::native::ToolReceipt as Read;

#[derive(Clone)]
pub(crate) struct Chain {
    wire: ToolTurn,
    journal: EffectJournal,
    reads: Vec<Read>,
    sensitive: Vec<Binding>,
    bytes: usize,
    // These proposals belong to the same already billed assistant message.
    // They were validated but have not reserved or executed an effect.
    remaining: Queue,
}

type Queue = std::collections::VecDeque<(EffectCall, Binding)>;

#[derive(serde::Serialize, serde::Deserialize)]
struct Batch {
    first: usize,
    queued: Queue,
}

// These handlers own a continuation, an approval or a separate permit.
// They run serially inside the original assistant turn.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Single {
    Desktop,
    Console,
    Screenshot,
    ServiceSkill,
    Media,
    File,
    Probe,
    Mail,
    Process,
    Summary,
    Delegate,
    MailChange,
    ProcessWait,
    Input,
    ConversationStart,
}

fn single_turn(context: &Context, call: &EffectCall, binding: &Binding) -> Option<Single> {
    let name = call.tool_name.as_str();
    if native::desktop::is_tool(name) {
        return Some(Single::Desktop);
    }
    if native::console::command(name) {
        return Some(Single::Console);
    }
    if native::service_skill::direct(binding, call) {
        return Some(Single::ServiceSkill);
    }
    #[cfg(target_os = "linux")]
    if native::audio_message::direct(binding)
        || matches!(
            name,
            "image_read" | "audio_listen" | "audio_transcribe" | "video_read"
        )
    {
        return Some(Single::Media);
    }
    match name {
        #[cfg(target_os = "linux")]
        "chat_screenshot" => Some(Single::Screenshot),
        #[cfg(target_os = "linux")]
        "messenger_room_send_file" | "messenger_send_file_to_user" => Some(Single::File),
        _ if native::probe::required(call, binding) => Some(Single::Probe),
        _ if native::is_mail_read(name) => Some(Single::Mail),
        "mail_process" | "mail_reply" | "mail_forward" | "mail_send" | "mail_set_flags"
        | "mail_move" | "mail_trash" => Some(Single::MailChange),
        "process_prepare" | "process_respond" => Some(Single::Process),
        "process_start"
            if call.arguments.get("wait_for_completion") == Some(&Value::Bool(true))
                && matches!(context, Context::Work { .. }) =>
        {
            Some(Single::ProcessWait)
        }
        "process_start_conversation" if matches!(context, Context::Conversation { .. }) => {
            Some(Single::ConversationStart)
        }
        "memory_summarize" => Some(Single::Summary),
        crate::app::messenger::questions::TOOL | "goal_ask_referrer" | "process_activity_question" => Some(Single::Input),
        _ if matches!(context, Context::Work { .. })
            && (name == "work_run" || native::is_peer(call)) =>
        {
            Some(Single::Delegate)
        }
        _ => None,
    }
}

pub(crate) struct PendingBatch {
    human_reply: bool,
    turn: Turn,
    chain: Chain,
    batch: Batch,
}

use crate::app::inference::turns::Resume as TurnResume;
pub(crate) type Resume=TurnResume<Chain>;

pub(crate) enum Progress {
    Desktop(Box<desktop::Pending>),
    ServiceSkill(Chain, Box<crate::app::skill::change::files::Pending>),
    #[cfg(target_os = "linux")]
    File(
        Chain,
        Box<crate::app::messenger::native_history::delivery::files::Pending>,
    ),
    Mail(Box<mail::Pending>),
    Probe(Box<probe::Pending>),
    Deferred(Box<PendingBatch>),
    #[cfg(target_os = "linux")]
    Media(Box<media::Pending>),
    #[cfg(target_os = "linux")]
    Screenshot(Box<screenshot::Pending>),
    Process(Box<process::Pending>),
    Summary(Box<summary::Pending>),
    Children(Uuid),
    Input(Uuid),
    Question(Uuid),
    Continue(Chain),
    Waiting(Uuid),
}

pub(crate) struct Turn {
    history: Vec<crate::app::inference::contracts::PromptMessage>,
    allowance: usize,
    context: Context,
    definitions: Vec<Definition>,
    chain: Chain,
}

pub(crate) mod desktop;
mod nested;
mod recovery;
use nested::await_nested;
mod approval_checkpoint;
mod conversation_approval;
pub(crate) mod mail;
#[cfg(target_os = "linux")]
pub(crate) mod media;
mod memory_search;
mod questions;
pub(crate) mod probe;
pub(crate) mod process;
#[cfg(target_os = "linux")]
pub(crate) mod screenshot;
pub(crate) mod summary;
fn advance_wire(wire: &ToolTurn, reads: &[Read]) -> Result<ToolTurn, InferenceError> {
    let outputs = reads
        .iter()
        .map(|read| {
            let call = &read.call;
            let schema = wire
                .definitions
                .iter()
                .find(|(name, _, _)| name == &call.tool_name)
                .map(|(_, _, schema)| schema);
            let text = read.model_text(schema);
            (
                call.tool_call_id.as_str(),
                call.tool_name.as_str(),
                &call.arguments,
                text,
                read.rejected,
            )
        })
        .collect::<Vec<_>>();
    wire.advance(&outputs)
}

impl Turn {
    pub(crate) async fn admit(
        pool: &PgPool,
        tx: &mut Tx<'_>,
        context: Context,
        frozen: &Value,
        run: Uuid,
        previous: Option<&Chain>,
        encryption: Option<&Encryption>,
        desktop_model: Option<i32>,
    ) -> Result<Option<Self>, InferenceError> {
        if encryption.is_none() {
            return if previous.is_none() {
                Ok(None)
            } else {
                Err(InferenceError::Forbidden)
            };
        }
        let limit = match &context {
            Context::Work { .. } => allowance(tx, frozen).await?,
            Context::Conversation { .. } | Context::Deep { .. } => {
                conversation::execution::directory::remaining(tx, &context).await?
                    + previous.map_or(0, |chain| chain.journal.calls().len())
            }
        };
        if limit == 0 && previous.is_none() {
            return Ok(None);
        }
        let definitions = crate::app::orchestration::execution::catalogue::prepare(
            pool,
            tx,
            &context,
            encryption.ok_or(InferenceError::Forbidden)?,
            desktop_model,
        )
        .await?;
        if previous.is_some_and(|chain| {
            chain
                .reads
                .iter()
                .any(|r| native::desktop::is_tool(&r.call.tool_name))
        }) && !definitions.iter().any(|d| d.name == "vnc_open")
        {
            return Err(InferenceError::Forbidden);
        }
        let mut chain = match previous {
            Some(value) => value.clone(),
            None if definitions.is_empty() => return Ok(None),
            None => Chain {
                wire: ToolTurn::default(),
                journal: EffectJournal::new(run).map_err(|_| InferenceError::Forbidden)?,
                reads: Vec::new(),
                sensitive: Vec::new(),
                bytes: 0,
                remaining: Queue::new(),
            },
        };
        for binding in native::sensitive_context(&definitions) {
            if !chain.sensitive.contains(&binding) {
                chain.sensitive.push(binding);
            }
        }
        chain.wire.native_calls = true;
        chain.wire.definitions = definitions
            .iter()
            .map(|d| (d.name.clone(), d.description.clone(), d.schema.clone()))
            .collect();
        let turn = Self {
            history: serde_json::from_value(
                frozen.get("history").cloned().unwrap_or_else(|| json!([])),
            )
            .map_err(|_| InferenceError::Storage)?,
            allowance: limit,
            context,
            definitions,
            chain,
        };
        turn.verify(tx, encryption).await?;
        Ok(Some(turn))
    }

    pub(crate) fn desktop_skill(&self) -> Option<&'static str> {
        let Context::Conversation { .. } = &self.context else {
            return None;
        };
        native::desktop::skill(&self.definitions)
    }

    pub(crate) async fn message_context(
        &self,
        tx: &mut Tx<'_>,
        input: &str,
    ) -> Result<work::native_text::context::Hints, sqlx::Error> {
        use work::native_text::context::{Prepare, immediate};
        let Context::Conversation {
            claim, requester, ..
        } = &self.context
        else {
            return Ok(Default::default());
        };
        immediate(
            tx,
            Prepare::Message(claim.round_id),
            claim.agent_id,
            *requester,
            input,
            |name| {
                self.definitions
                    .iter()
                    .any(|d| d.offered_without_approval(name))
            },
        )
        .await
    }

    pub(crate) fn remainder(&self) -> Option<(Uuid, Box<Chain>)> {
        self.chain
            .remaining
            .front()
            .map(|(call, _)| (call.turn_id, Box::new(self.chain.clone())))
    }

    pub(crate) fn contains_receipts(&self) -> bool {
        !self.chain.reads.is_empty() || !self.chain.sensitive.is_empty()
    }

    pub(crate) fn wire(&self) -> ToolTurn {
        self.chain.wire.clone()
    }

    pub(crate) fn tool_calls(&self) -> u64 {
        self.chain.journal.calls().len() as u64
    }

    pub(crate) fn used(&self) -> Vec<String> {
        let mut names = Vec::new();
        for read in &self.chain.reads {
            if !names.contains(&read.call.tool_name) {
                names.push(read.call.tool_name.clone());
            }
        }
        names
    }

    /// The provider ran outside the admission transaction. Lock the room
    /// again before verifying receipts or locking the approval owner, even
    /// when the very first tool call asks for permission.
    pub(crate) async fn verify_reply(
        &self,
        tx: &mut Tx<'_>,
        encryption: Option<&Encryption>,
    ) -> Result<(), InferenceError> {
        let origin = match &self.context {
            Context::Conversation { claim, .. } => Some(claim.origin()),
            Context::Deep { claim, .. } => Some(claim.origin()),
            Context::Work { .. } => None,
        };
        if let Some(origin) = origin {
            conversation::inference::lock_directory_room(tx, origin).await?;
        }
        self.verify(tx, encryption).await
    }

    async fn verify(
        &self,
        tx: &mut Tx<'_>,
        encryption: Option<&Encryption>,
    ) -> Result<(), InferenceError> {
        native::verify_sensitive_context(tx, &self.context, &self.chain.sensitive).await?;
        for read in &self.chain.reads {
            read.verify(
                tx,
                &self.context,
                encryption.ok_or(InferenceError::Forbidden)?,
            )
            .await?;
        }
        Ok(())
    }

    /// Persist the exact catalogue grants alongside a successful answer. A
    /// separate worker may publish the answer after a crash or a policy edit.
    pub(crate) async fn seal_context(
        &self,
        tx: &mut Tx<'_>,
        encryption: Option<&Encryption>,
    ) -> Result<(), InferenceError> {
        if self.chain.sensitive.is_empty() {
            return Ok(());
        }
        let key = encryption.ok_or(InferenceError::Forbidden)?;
        let Context::Work { claim, lease_token } = &self.context else {
            return conversation::execution::directory::record(
                tx,
                &self.context,
                &self.chain.reads,
                &self.chain.sensitive,
                0,
                key,
            )
            .await;
        };
        let text = serde_json::to_string(&(
            claim.work_id,
            claim.attempt_id,
            claim.run_id,
            &self.chain.sensitive,
        ))
        .map_err(|_| InferenceError::Storage)?;
        checkpoint::save_context(tx, claim, *lease_token, key.encrypt(&text)).await
    }

    pub(crate) async fn invoke(
        &self,
        store: &InferenceStore,
        tx: &mut Tx<'_>,
        call_id: Uuid,
        result: &AIResult,
        inference: Uuid,
        encryption: Option<&Encryption>,
    ) -> Result<Progress, InferenceError> {
        let mut chain = self.chain.clone();
        let mut batch = Batch {
            first: chain.reads.len(),
            queued: Default::default(),
        };
        let invalid = || InferenceError::Protocol("Invalid tool proposal");
        for proposal in &result.messages {
            let Some(arguments) = &proposal.tool_arguments else {
                continue;
            };
            let name = proposal.tool_name.as_deref().ok_or_else(invalid)?;
            let id = proposal
                .tool_call_external_id
                .as_deref()
                .filter(|id| !id.trim().is_empty() && !id.contains('\0'))
                .ok_or_else(invalid)?;
            let definition = self
                .definitions
                .iter()
                .find(|def| def.name == name)
                .ok_or(InferenceError::Forbidden)?;
            if chain.journal.calls().len() >= self.allowance {
                return Err(InferenceError::BudgetExhausted);
            }
            let mut input = arguments.clone();
            crate::app::mcp::arguments::normalize(&definition.schema, &mut input);
            let call = EffectCall {
                operation_id: Uuid::new_v4(),
                turn_id: call_id,
                tool_call_id: id.into(),
                tool_name: name.into(),
                arguments: input,
                policy: definition.policy,
            };
            chain.journal.prepare(call.clone()).map_err(|_| invalid())?;
            let mut binding = definition.for_call(&call.arguments).binding;
            binding.bind_contact_account(tx, &call).await?;
            Box::pin(native::probe::bind_mcp(tx, &self.context, encryption, &mut binding, &call)).await?;
            batch.queued.push_back((call, binding));
        }
        // Validate the entire assistant turn before admitting the first
        // proposal. A truncated batch never causes a partial dispatch.
        let expected = batch
            .queued
            .iter()
            .map(|(call, _)| {
                (
                    call.tool_call_id.as_str(),
                    call.tool_name.as_str(),
                    &call.arguments,
                    String::new(),
                    false,
                )
            })
            .collect::<Vec<_>>();
        chain.wire.advance(&expected)?;
        Box::pin(self.execute_batch(store, tx, call_id, inference, encryption, chain, batch)).await
    }

    // Seal a pre-dispatch refusal under the same operation and account as
    // a local mutation, so replay can verify it without running the action.
    async fn reject_local(
        &self,
        tx: &mut Tx<'_>,
        key: &Encryption,
        mut chain: Chain,
        call: EffectCall,
        binding: Binding,
        message: &'static str,
    ) -> Result<Progress, InferenceError> {
        let Context::Work { claim, lease_token } = &self.context else {
            return Err(InferenceError::Forbidden);
        };
        let first = chain.reads.len();
        let content = json!(message);
        work::inference::tool_effects::reserve(tx, claim, *lease_token, &call, &binding).await?;
        work::inference::tool_effects::finish(tx, claim, &call, &binding, &content).await?;
        chain.record(call, binding, Outcome::Rejected(content), None)?;
        self.trace_tools(tx, &chain.reads[first..]).await?;
        Ok(Progress::Continue(
            self.advance(tx, chain, first, key).await?,
        ))
    }

    async fn reject_preparation(
        &self,
        tx: &mut Tx<'_>,
        key: &Encryption,
        mut chain: Chain,
        call: EffectCall,
        binding: Binding,
        error: InferenceError,
    ) -> Result<Progress, InferenceError> {
        let first = chain.reads.len();
        let outcome = Box::pin(native::reject_preparation(
            tx,
            &self.context,
            &binding,
            &call,
            error,
        ))
        .await?;
        chain.record(call, binding, outcome, None)?;
        self.trace_tools(tx, &chain.reads[first..]).await?;
        Ok(Progress::Continue(
            self.advance(tx, chain, first, key).await?,
        ))
    }

    async fn execute_batch(
        &self,
        store: &InferenceStore,
        tx: &mut Tx<'_>,
        call_id: Uuid,
        inference: Uuid,
        encryption: Option<&Encryption>,
        mut chain: Chain,
        mut batch: Batch,
    ) -> Result<Progress, InferenceError> {
        // Keep ordinary calls together up to the next independent handler.
        // Every handler still performs its own live authorization and commit.
        let mut single = None;
        let mut split = None;
        for (index, (call, binding)) in batch.queued.iter().enumerate() {
            let handler = match single_turn(&self.context, call, binding) {
                Some(handler) => handler,
                None if native::probe::mounted_file(tx, &self.context, call, binding).await? => {
                    Single::Probe
                }
                None => continue,
            };
            if index == 0 {
                single = Some(handler);
            }
            split = Some(index.max(1));
            break;
        }
        if let Some(at) = split
            && at < batch.queued.len()
        {
            chain.remaining = batch.queued.split_off(at);
        }
        if single == Some(Single::Desktop) {
            let (call, binding) = batch.queued.pop_front().ok_or(InferenceError::Forbidden)?;
            return Box::pin(desktop::prepare(
                tx,
                self,
                chain,
                call,
                binding,
                encryption.ok_or(InferenceError::Forbidden)?,
            ))
            .await;
        }
        if single == Some(Single::Console) {
            let (call, binding) = batch.queued.front().ok_or(InferenceError::Forbidden)?;
            let key = encryption.ok_or(InferenceError::Forbidden)?;
            self.verify(tx, Some(key)).await?;
            if let Err(error) = native::console::validate(binding, call, &chain.reads) {
                if !matches!(error, InferenceError::InvalidRequest(_)) {
                    return Err(error);
                }
                let (call, binding) = batch.queued.pop_front().ok_or(InferenceError::Forbidden)?;
                chain.record(call, binding, native::console::rejected(), None)?;
                self.trace_tools(tx, &chain.reads[batch.first..]).await?;
                return Ok(Progress::Continue(
                    self.advance(tx, chain, batch.first, key).await?,
                ));
            }
        }
        #[cfg(target_os = "linux")]
        if single == Some(Single::Screenshot) {
            let (call, binding) = batch.queued.pop_front().ok_or(InferenceError::Forbidden)?;
            return Box::pin(screenshot::prepare(
                tx,
                self,
                chain,
                call,
                binding,
                encryption.ok_or(InferenceError::Forbidden)?,
            ))
            .await;
        }
        let mut waiting = false;
        for (call, binding) in &batch.queued {
            if native::conversation_approval::required(&self.context, binding) {
                Box::pin(native::conversation_approval::request(
                    tx,
                    &self.context,
                    encryption.ok_or(InferenceError::Forbidden)?,
                    binding,
                    call,
                ))
                .await?;
                waiting = true;
            }
        }
        // Release the provider slot and recheck the full turn before dispatch.
        if waiting
            || batch
                .queued
                .iter()
                .any(|(call, _)| native::memory_search::requested(call))
                && batch.queued.iter().all(|(call, _)| {
                    call.policy == EffectPolicy::Read
                        && matches!(
                            call.tool_name.as_str(),
                            "file_search"
                                | "file_schemes"
                                | "file_info"
                                | "file_list"
                                | "file_read"
                        )
                })
        {
            let turn = Turn {
                history: self.history.clone(),
                allowance: self.allowance,
                context: self.context.clone(),
                definitions: Vec::new(),
                chain: self.chain.clone(),
            };
            let pending = Box::new(PendingBatch { turn, chain, batch, human_reply:false });
            if waiting {
                pending
                    .checkpoint(
                        tx,
                        inference,
                        call_id,
                        encryption.ok_or(InferenceError::Forbidden)?,
                    )
                    .await?;
            }
            return Ok(Progress::Deferred(pending));
        }
        if single == Some(Single::ServiceSkill) {
            let key = encryption.ok_or(InferenceError::Forbidden)?;
            self.verify(tx, Some(key)).await?;
            let (call, binding) = batch.queued.pop_front().ok_or(InferenceError::Forbidden)?;
            let (outcome, pending) = Box::pin(native::service_skill::prepare(
                tx,
                &self.context,
                &binding,
                &call,
            ))
            .await?;
            chain.record(call, binding, outcome, None)?;
            self.trace_tools(tx, &chain.reads[batch.first..]).await?;
            let next = self.advance(tx, chain, batch.first, key).await?;
            return Ok(match pending {
                Some(guard) => Progress::ServiceSkill(next, Box::new(guard)),
                None => Progress::Continue(next),
            });
        }
        #[cfg(target_os = "linux")]
        if single == Some(Single::Media) {
            let (call, binding) = batch.queued.pop_front().ok_or(InferenceError::Forbidden)?;
            return Box::pin(media::prepare(
                tx,
                self,
                chain,
                call,
                binding,
                encryption.ok_or(InferenceError::Forbidden)?,
            ))
            .await;
        }
        #[cfg(target_os = "linux")]
        if single == Some(Single::File) {
            let key = encryption.ok_or(InferenceError::Forbidden)?;
            let (call, binding) = batch.queued.pop_front().ok_or(InferenceError::Forbidden)?;
            let (outcome, pending) = Box::pin(native::delivery::prepare(
                tx,
                &self.context,
                &binding,
                &call,
            ))
            .await?;
            chain.record(call, binding, outcome, None)?;
            self.trace_tools(tx, &chain.reads[batch.first..]).await?;
            let next = self.advance(tx, chain, batch.first, key).await?;
            return Ok(match pending {
                Some(file) => Progress::File(next, Box::new(file)),
                None => Progress::Continue(next),
            });
        }
        if single == Some(Single::Probe)
            || (single == Some(Single::Console)
                && batch
                    .queued
                    .front()
                    .is_some_and(|(_, binding)| native::console::direct(binding)))
        {
            let (call, binding) = batch.queued.pop_front().ok_or(InferenceError::Forbidden)?;
            return Box::pin(probe::prepare(
                tx,
                self,
                chain,
                call,
                binding,
                encryption.ok_or(InferenceError::Forbidden)?,
            ))
            .await;
        }
        if single == Some(Single::Mail) {
            let (call, binding) = batch.queued.pop_front().ok_or(InferenceError::Forbidden)?;
            return Box::pin(mail::prepare(
                tx,
                self,
                chain,
                call,
                binding,
                encryption.ok_or(InferenceError::Forbidden)?,
            ))
            .await;
        }
        if single == Some(Single::Process)
            && let Some((call, binding)) = batch.queued.front()
            && Box::pin(process::needs_assessment(tx, &self.context, binding, call)).await?
        {
            let (call, binding) = batch.queued.pop_front().ok_or(InferenceError::Forbidden)?;
            return Box::pin(process::prepare(
                tx,
                store,
                inference,
                self,
                chain,
                call,
                binding,
                encryption.ok_or(InferenceError::Forbidden)?,
            ))
            .await;
        }
        if single == Some(Single::Summary) {
            let (call, binding) = batch.queued.pop_front().ok_or(InferenceError::Forbidden)?;
            let key = encryption.ok_or(InferenceError::Forbidden)?;
            return Box::pin(summary::prepare(
                tx, store, inference, self, chain, call, binding, key,
            ))
            .await;
        }
        if single == Some(Single::Delegate) {
            let key = encryption.ok_or(InferenceError::Forbidden)?;
            self.verify(tx, Some(key)).await?;
            let (call, binding) = batch.queued.pop_front().ok_or(InferenceError::Forbidden)?;
            let id = match native::delegate(tx, &self.context, &binding, &call, key, store).await {
                Err(InferenceError::MissingModel(setting)) => {
                    return self
                        .reject_local(tx, key, chain, call, binding, setting.message("en"))
                        .await;
                }
                Err(InferenceError::InvalidRequest(_))
                    if call.tool_name == "work_run"
                        && matches!(&self.context, Context::Work { claim, .. }
                        if claim.driver == work::inference::WorkDriver::ClaudeEmbedded) =>
                {
                    // The launcher rolled back its savepoint. No child was started.
                    return self.reject_local(tx, key, chain, call, binding,
                        "No child Work was started. Check the intended agent_id against agent_list and supply a non-empty label and objective. Do not repeat this request."
                    ).await;
                }
                result => result?,
            };
            chain.record(
                call,
                binding,
                Outcome::Completed(json!(format!("galaris://work/{id}"))),
                None,
            )?;
            self.trace_tools(tx, &chain.reads[batch.first..]).await?;
            self.advance(tx, chain, batch.first, key).await?;
            return Ok(Progress::Children(id));
        }
        self.dispatch(
            tx,
            inference,
            encryption.ok_or(InferenceError::Forbidden)?,
            chain,
            batch,
            None,
        )
        .await
    }

    async fn dispatch(
        &self,
        tx: &mut Tx<'_>,
        inference: Uuid,
        key: &Encryption,
        mut chain: Chain,
        mut batch: Batch,
        mut copy: Option<Value>,
    ) -> Result<Progress, InferenceError> {
        if batch.first > chain.reads.len() {
            return Err(InferenceError::Forbidden);
        }
        while let Some((call, mut binding)) = batch.queued.pop_front() {
            if matches!(
                call.tool_name.as_str(),
                "mail_process"
                    | "mail_reply"
                    | "mail_forward"
                    | "mail_send"
                    | "mail_set_flags"
                    | "mail_move"
                    | "mail_trash"
            ) {
                match Box::pin(native::prepare_mail_processing(
                    tx,
                    &self.context,
                    &mut binding,
                    &call,
                    key,
                ))
                .await?
                {
                    native::MailDispatch::Rejected(outcome) => {
                        chain.record(call, binding, outcome, None)?;
                        continue;
                    }
                    native::MailDispatch::Remote => {
                        if batch.first != chain.reads.len() || !batch.queued.is_empty() {
                            return Err(InferenceError::InvalidRequest(
                                "Change Mail in a separate turn.",
                            ));
                        }
                        return Box::pin(mail::prepare(tx, self, chain, call, binding, key)).await;
                    }
                    native::MailDispatch::Local => {}
                }
            }
            let outcome = match (&self.context, call.tool_name.as_str()) {
                _ if native::conversation_approval::required(&self.context, &binding) => {
                    Box::pin(native::conversation_approval::execute(
                        tx,
                        &self.context,
                        key,
                        &binding,
                        &call,
                    ))
                    .await?
                }
                (
                    Context::Conversation { .. },
                    "document_show" | "process_start_conversation" | "process_respond",
                ) => {
                    Box::pin(native::conversation_approval::execute(
                        tx,
                        &self.context,
                        key,
                        &binding,
                        &call,
                    ))
                    .await?
                }
                (Context::Conversation { .. }, "chat_choice_resolve") => Outcome::Completed(
                    Box::pin(native::resolve_choice(
                        tx,
                        &self.context,
                        &binding,
                        &call,
                        key,
                        true,
                    ))
                    .await?,
                ),
                (Context::Conversation { .. }, "chat_repository_show") => {
                    Box::pin(native::display_repository(
                        tx,
                        &self.context,
                        &binding,
                        &call,
                        key,
                    ))
                    .await?
                }
                (Context::Conversation { .. }, "work_run") => {
                    native::invoke_submission(tx, &self.context, &binding, &call, key, &chain.reads)
                        .await?
                }
                (Context::Conversation { .. }, "work_pause" | "work_resume" | "work_cancel") => {
                    native::invoke_conversation_control(
                        tx,
                        &self.context,
                        &binding,
                        &call,
                        &chain.reads,
                    )
                    .await?
                }
                _ => {
                    native::invoke_observed(tx, &self.context, &binding, &call, key, copy.take())
                        .await?
                }
            };
            if let Outcome::ApprovalRequired(request) = outcome {
                chain
                    .journal
                    .defer_authorization(&call, request)
                    .map_err(|_| InferenceError::Forbidden)?;
                self.trace_tools(tx, &chain.reads[batch.first..]).await?;
                self.park(tx, key, inference, request, &chain, call, binding, &batch)
                    .await?;
                return Ok(Progress::Waiting(request));
            }
            let (outcome,question) = match outcome {
                Outcome::WaitingForInput(native::InputWait::Reply) => {
                    let question = call.operation_id;
                    let proposal = call.turn_id;
                    batch.queued.push_front((call,binding));
                    let turn=Turn {history:self.history.clone(),allowance:self.allowance,
                        context:self.context.clone(),definitions:Vec::new(),chain:self.chain.clone()};
                    let pending = Box::new(PendingBatch { turn, chain, batch, human_reply:true });
                    if matches!(&self.context, Context::Work {claim,..}
                        if claim.driver == work::inference::WorkDriver::ClaudeEmbedded) {
                        let Context::Work {claim,..}=&self.context else {return Err(InferenceError::Forbidden)};
                        let pair=pending.batch.queued.front().ok_or(InferenceError::Forbidden)?;
                        let sealed=key.encrypt(&serde_json::to_string(pair).map_err(|_|InferenceError::Storage)?);
                        crate::app::work::questions::seal_sdk(tx,claim.attempt_id,question,&sealed).await
                            .map_err(|_|InferenceError::Storage)?;
                        return Ok(Progress::Question(question));
                    }
                    pending.checkpoint(tx, inference, proposal, key).await?;
                    return Ok(Progress::Question(question));
                }
                Outcome::WaitingForInput(native::InputWait::Domain(receipt)) =>
                    (Outcome::Completed(receipt),true),
                other => (other,false),
            };
            chain.record(call, binding, outcome, None)?;
            if question {
                let Context::Work { claim, .. } = &self.context else {
                    return Err(InferenceError::Forbidden);
                };
                if !batch.queued.is_empty() || chain.reads.len() != batch.first + 1 {
                    return Err(InferenceError::Forbidden);
                }
                let id = checkpoint::pending_input(tx, claim.work_id).await?;
                self.trace_tools(tx, &chain.reads[batch.first..]).await?;
                self.advance(tx, chain, batch.first, key).await?;
                return Ok(Progress::Input(id));
            }
        }
        self.trace_tools(tx, &chain.reads[batch.first..]).await?;
        self.advance(tx, chain, batch.first, key)
            .await
            .map(Progress::Continue)
    }

    /// Attribute each settled proposal to the physical call that produced
    /// it, including a batch resumed under a different Work lease. Never copy
    /// arguments, results or provider-controlled IDs out of the sealed record.
    async fn trace_tools(&self, tx: &mut Tx<'_>, receipts: &[Read]) -> Result<(), InferenceError> {
        let Some(first) = receipts.first() else {
            return Ok(());
        };
        let turn = first.call.turn_id;
        if receipts.iter().any(|receipt| receipt.call.turn_id != turn) {
            return Err(InferenceError::Forbidden);
        }
        let (agent, run, driver) = match &self.context {
            Context::Work { claim, .. }
                if claim.driver == work::inference::WorkDriver::ClaudeEmbedded =>
            {
                if receipts.len() != 1 {
                    return Err(InferenceError::Forbidden);
                }
                return embedded::complete(tx, claim, first).await;
            }
            Context::Work { claim, .. } => (claim.agent_id, claim.run_id, claim.driver.code()),
            Context::Conversation { claim, .. } => (claim.agent_id, claim.round_id, "internal"),
            Context::Deep { claim, .. } => {
                (claim.agent_id, claim.submission_id, claim.driver.code())
            }
        };
        // The physical call keeps the cumulative list even when the previous
        // part committed before a provider or a human reply was available.
        let previous = self
            .chain
            .reads
            .iter()
            .take_while(|r| r.call.operation_id != first.call.operation_id)
            .filter(|r| r.call.turn_id == turn);
        let tools: Vec<Value> = previous.chain(receipts.iter()).map(|receipt| json!({
            "id": receipt.call.operation_id, "type":"function", "name":receipt.call.tool_name,
            "status": if receipt.rejected { "rejected" } else { "completed" },
        })).collect();
        let changed = sqlx::query(
            "UPDATE public.llm_calls SET tool_calls=$4,updated_at=clock_timestamp()
             WHERE id=$1 AND agent_id=$2 AND agent_run_id=$3 AND deleted_at IS NULL
               AND (status='running' OR (status='completed' AND finish_reason='tool_calls'))
               AND tool_calls <@ $4::jsonb",
        )
        .bind(turn)
        .bind(agent)
        .bind(run)
        .bind(json!(tools))
        .execute(&mut **tx)
        .await
        .map_err(|_| InferenceError::Storage)?;
        if changed.rows_affected() != 1 {
            return Err(InferenceError::Forbidden);
        }
        if receipts.iter().any(|receipt| receipt.rejected) {
            Box::pin(incident::capture(tx, turn, agent, run, driver, receipts)).await;
        }
        Ok(())
    }

    async fn advance(
        &self,
        tx: &mut Tx<'_>,
        mut chain: Chain,
        first: usize,
        key: &Encryption,
    ) -> Result<Chain, InferenceError> {
        if let Context::Work { claim, lease_token } = &self.context
            && claim.driver == work::inference::WorkDriver::ClaudeEmbedded
        {
            // The SDK owns the transcript. Only authenticated native receipts
            // survive here, never a Rig continuation for an SDK call.
            checkpoint::save_tools(tx, claim, *lease_token, &chain.reads, key, |_| Ok(None))
                .await?;
            return Ok(chain);
        }
        let turn = chain
            .reads
            .get(first)
            .ok_or(InferenceError::Forbidden)?
            .call
            .turn_id;
        let start = chain.turn_start(turn);
        if chain.remaining.is_empty() {
            chain.wire = advance_wire(&self.chain.wire, &chain.reads[start..])?;
        }
        if !matches!(&self.context, Context::Work { .. }) {
            conversation::execution::directory::record(
                tx,
                &self.context,
                &chain.reads,
                &chain.sensitive,
                chain.reads.len() - first,
                key,
            )
            .await?;
            return Ok(chain);
        }
        let Context::Work { claim, lease_token } = &self.context else {
            return Err(InferenceError::Forbidden);
        };
        checkpoint::save_tools(tx, claim, *lease_token, &chain.reads, key, |text| {
            self.seal_recovery(&chain, start, text, key)
        })
        .await?;
        Ok(chain)
    }
}

impl Chain {
    fn turn_start(&self, turn: Uuid) -> usize {
        self.reads
            .iter()
            .rposition(|r| r.call.turn_id != turn)
            .map_or(0, |i| i + 1)
    }

    pub(crate) async fn continue_turn(
        &self,
        store: &InferenceStore,
        tx: &mut Tx<'_>,
        parent: &Claim,
        call_id: Uuid,
        request: &InferenceRequest,
        key: Option<&Encryption>,
        shutdown: &CancellationToken,
    ) -> Result<Progress, InferenceError> {
        use crate::app::orchestration::checkpoint::effects::Recovery;
        if shutdown.is_cancelled() {
            return Err(InferenceError::Cancelled);
        }
        let key = key.ok_or(InferenceError::Forbidden)?;
        let inference = parent.lease.inference_id;
        let context = match request.origin {
            InferenceOrigin::Work { .. } => {
                work::execution::check_in_flight_in(tx, inference, request, &parent.authority)
                    .await?;
                let proof = parent
                    .authority
                    .origin_claim
                    .as_ref()
                    .ok_or(InferenceError::Forbidden)?;
                Context::Work {
                    claim: serde_json::from_value(proof["claim"].clone())
                        .map_err(|_| InferenceError::Forbidden)?,
                    lease_token: serde_json::from_value(proof["lease_token"].clone())
                        .map_err(|_| InferenceError::Forbidden)?,
                }
            }
            InferenceOrigin::Conversation { .. } | InferenceOrigin::Deep { .. } => {
                Box::pin(conversation::execution::authorize_bound_call(
                    tx,
                    inference,
                    request,
                    &parent.authority,
                    Some(key),
                    false,
                ))
                .await?
                .directory
                .ok_or(InferenceError::Forbidden)?
            }
            _ => return Err(InferenceError::Forbidden),
        };
        let limit = match &context {
            Context::Work { .. } => allowance(tx, &parent.request).await?,
            _ => conversation::execution::directory::remaining(tx, &context)
                .await?
                .saturating_add(self.reads.len()),
        };
        if self.journal.calls().len() > limit {
            return Err(InferenceError::BudgetExhausted);
        }
        if !self.journal.calls().eq(self
            .reads
            .iter()
            .map(|r| &r.call)
            .chain(self.remaining.iter().map(|(c, _)| c)))
            || self.remaining.iter().any(|(call, _)| {
                call.turn_id != call_id
                    || !matches!(
                        self.journal.recovery(call),
                        Ok(Recovery::Ready {
                            approval_request_id: None
                        })
                    )
            })
        {
            return Err(InferenceError::Forbidden);
        }
        let mut chain = self.clone();
        let batch = Batch {
            first: self.reads.len(),
            queued: std::mem::take(&mut chain.remaining),
        };
        let turn = Turn {
            history: request.history.clone(),
            context,
            allowance: limit,
            definitions: Vec::new(),
            chain: chain.clone(),
        };
        turn.verify_reply(tx, Some(key)).await?;
        // Never consume an unapproved or paused entry. A settled record for
        // this exact turn can now be replaced by the next step atomically.
        if let Some(marker) = approval_checkpoint::locked(tx, parent).await? {
            if marker["settled"] != true
                || marker["paused"] == true
                || marker["turn"] != json!(call_id)
                || marker["attempt"] != json!(parent.lease.attempt_id)
            {
                return Err(InferenceError::Forbidden);
            }
            sqlx::query("UPDATE llm_inferences SET authority=authority-'approval_batch',revision=revision+1 WHERE id=$1")
                .bind(inference).execute(&mut **tx).await.map_err(|_| InferenceError::Storage)?;
            crate::app::inference::store::record_control(tx, inference)
                .await
                .map_err(|_| InferenceError::Storage)?;
        }
        Box::pin(turn.execute_batch(store, tx, call_id, inference, Some(key), chain, batch)).await
    }

    pub(crate) fn more(&self) -> bool {
        !self.remaining.is_empty()
    }

    fn record(
        &mut self,
        call: EffectCall,
        binding: Binding,
        outcome: Outcome,
        approval: Option<Uuid>,
    ) -> Result<(), InferenceError> {
        let (content, rejected, observed_references) = match outcome {
            Outcome::Completed(value) => (value, false, None),
            Outcome::Observed(value, references) => (value, false, Some(references)),
            Outcome::Rejected(value) => (value, true, None),
            Outcome::WaitingForInput(_) | Outcome::ApprovalRequired(_) => return Err(InferenceError::Forbidden),
        };
        let bytes = serde_json::to_vec(&content).map_err(|_| InferenceError::Storage)?;
        self.bytes = self.bytes.saturating_add(bytes.len());
        let receipt = json!({"digest":format!("{:x}",Sha256::digest(bytes)),"rejected":rejected});
        if rejected
            && (content == Read::SEPARATE_TURN || !native::desktop::is_tool(&call.tool_name))
        {
            self.journal
                .reject_before_dispatch(&call, approval, receipt)
                .map_err(|_| InferenceError::Forbidden)?;
        } else {
            if let Some(request) = approval {
                self.journal
                    .approve(&call, request)
                    .map_err(|_| InferenceError::Forbidden)?;
            }
            self.journal
                .start(&call)
                .map_err(|_| InferenceError::Forbidden)?;
            self.journal
                .complete(&call, Receipt::Returned(receipt))
                .map_err(|_| InferenceError::Forbidden)?;
        }
        self.reads.push(Read {
            catalogue_change: None,
            observed_references,
            memory_query: None,
            attachment: None,
            call,
            binding,
            content,
            rejected,
            approval,
        });
        Ok(())
    }
}

impl Turn {
    async fn park(
        &self,
        tx: &mut Tx<'_>,
        key: &Encryption,
        inference_id: Uuid,
        request_id: Uuid,
        chain: &Chain,
        call: EffectCall,
        binding: Binding,
        batch: &Batch,
    ) -> Result<(), InferenceError> {
        let Context::Work { claim, lease_token } = &self.context else {
            return Err(InferenceError::Forbidden);
        };
        let active = work::inference::authorize_work(tx, claim).await?;
        if *lease_token != active.lease_token {
            return Err(InferenceError::Forbidden);
        }
        // Keep the validated logical inputs and effect journal separate
        // from the Rig provider transcript. Both live in one sealed record.
        let checkpoint = RigCheckpoint {
            history: self.history.clone(),
            journal: chain.journal.clone(),
            progress: RigProgress::WaitingForAuthorization,
        }
        .snapshot()
        .map_err(|_| InferenceError::Storage)?
        .into_value();
        let held = work::execution::WaitingTool {
            claim: claim.clone(),
            lease_token: *lease_token,
            inference_id,
            request_id,
            requester: active.requester_user_id.ok_or(InferenceError::Forbidden)?,
            binding,
            call,
            continuation: json!({"version":2,"batch":batch,"remaining":chain.remaining,"wire":chain.wire.checkpoint()?,"reads":chain.reads,
                "checkpoint":checkpoint,"bytes":chain.bytes,"sensitive":chain.sensitive}),
        };
        checkpoint::save_wait(tx, &held, key).await
    }
}

pub(crate) async fn verify_lease(tx: &mut Tx<'_>, claim: &Claim) -> Result<(), InferenceError> {
    approval_checkpoint::locked(tx, claim).await.map(|_| ())
}

pub(crate) async fn resume(
    store: &InferenceStore,
    pool: &PgPool,
    request: &InferenceRequest,
    claim: &Claim,
    key: Option<&Encryption>,
    shutdown: &CancellationToken,
) -> Result<Resume, InferenceError> {
    if matches!(
        request.origin,
        InferenceOrigin::Work { .. } | InferenceOrigin::Conversation { .. }
    ) && let Some(restored) = Box::pin(approval_checkpoint::resume(
        store, pool, request, claim, key, shutdown,
    ))
    .await?
    {
        return Ok(restored);
    }
    let InferenceOrigin::Work {
        work_id,
        attempt_id,
    } = request.origin
    else {
        return Ok(Resume::Fresh);
    };
    if request.purpose != "agent.exec" {
        return Ok(Resume::Fresh);
    }
    let mut tx = pool.begin().await.map_err(|_| InferenceError::Storage)?;
    let Some((waiting, restore)) = checkpoint::resume_markers(&mut tx, work_id, attempt_id).await?
    else {
        return Ok(Resume::Fresh);
    };
    let key = key.ok_or(InferenceError::Forbidden)?;
    let request_id = match (waiting, restore) {
        (Some(id), None) => id,
        (None, Some(previous)) => return Ok(Resume::RestoreInterrupted(previous)),
        _ => return Err(InferenceError::Forbidden),
    };
    let held = work::execution::waiting_tool(&mut tx, key, work_id, request_id, true)
        .await?
        .ok_or(InferenceError::Forbidden)?;
    if held.inference_id != claim.lease.inference_id
        || held.claim.attempt_id != attempt_id
        || held.claim.run_id != request.run_id
    {
        return Err(InferenceError::Forbidden);
    }
    work::execution::check_in_flight_in(
        &mut tx,
        claim.lease.inference_id,
        request,
        &claim.authority,
    )
    .await?;
    let checkpoint = match held.continuation["version"].as_u64() {
        // Previously sealed waits stored the journal next to the wire state.
        Some(1) => RigCheckpoint {
            history: request.history.clone(),
            journal: EffectJournal::read(held.continuation["journal"].clone(), request.run_id)
                .map_err(|_| InferenceError::Storage)?,
            progress: RigProgress::WaitingForAuthorization,
        },
        Some(2) => Checkpoint::read(
            held.continuation["checkpoint"].clone(),
            "internal",
            &request.run_id.to_string(),
        )
        .and_then(Checkpoint::into_rig)
        .map_err(|_| InferenceError::Forbidden)?,
        _ => return Err(InferenceError::Forbidden),
    };
    let journal = checkpoint
        .waiting_journal(&request.history, &held.call, request_id)
        .map_err(|_| InferenceError::Forbidden)?;
    let chain = Chain {
        wire: ToolTurn::restore(held.continuation["wire"].clone())?,
        remaining: serde_json::from_value(
            held.continuation
                .get("remaining")
                .cloned()
                .unwrap_or_else(|| json!([])),
        )
        .map_err(|_| InferenceError::Forbidden)?,
        journal,
        sensitive: serde_json::from_value(
            held.continuation
                .get("sensitive")
                .cloned()
                .unwrap_or_else(|| json!([])),
        )
        .map_err(|_| InferenceError::Storage)?,
        reads: serde_json::from_value(held.continuation["reads"].clone())
            .map_err(|_| InferenceError::Storage)?,
        bytes: serde_json::from_value(held.continuation["bytes"].clone())
            .map_err(|_| InferenceError::Storage)?,
    };
    let allowance = allowance(&mut tx, &claim.request).await?;
    if chain.journal.calls().len() > allowance {
        return Err(InferenceError::BudgetExhausted);
    }
    let turn = Turn {
        history: request.history.clone(),
        allowance,
        context: Context::Work {
            claim: held.claim,
            lease_token: held.lease_token,
        },
        definitions: Vec::new(),
        chain,
    };
    turn.verify(&mut tx, Some(key)).await?;
    if native::console::command(&held.call.tool_name) {
        native::console::validate(&held.binding, &held.call, &turn.chain.reads)?;
    }
    approval_checkpoint::locked(&mut tx, claim).await?;
    if let Some(job) = native::prepare_dispatch(
        &mut tx,
        &turn.context,
        &held.binding,
        &held.call,
        request_id,
        key,
    )
    .await?
    {
        approval_checkpoint::locked(&mut tx, claim).await?;
        tx.commit().await.map_err(|_| InferenceError::Storage)?;
        // The image provider has its own permit. Renew the parent inference
        // independently and settle the paid request even if the caller stops.
        let cancellation = shutdown.child_token();
        let effect = job.execute(pool, key, cancellation.clone());
        tokio::pin!(effect);
        let watch = async {
            let mut clock = tokio::time::interval(WORKER_INTERVAL);
            clock.set_missed_tick_behavior(MissedTickBehavior::Delay);
            loop {
                clock.tick().await;
                match store.heartbeat(&claim.lease).await {
                    Ok(ExecutionControl::Running) => (),
                    Ok(control) => break control_failure(control),
                    Err(_) => break InferenceError::Storage,
                }
                if let Err(failure) = check_origin(pool, Some(key), claim, request).await {
                    break failure;
                }
            }
        };
        tokio::select! {
            result=&mut effect=>{result?;},
            failure=watch=>{
                cancellation.cancel();
                let _settled=effect.await;
                return Err(failure)
            }
        }
        tx = pool.begin().await.map_err(|_| InferenceError::Storage)?;
        work::execution::check_in_flight_in(
            &mut tx,
            claim.lease.inference_id,
            request,
            &claim.authority,
        )
        .await?;
        turn.verify(&mut tx, Some(key)).await?;
        approval_checkpoint::locked(&mut tx, claim).await?;
    }
    let outcome = native::resume(
        &mut tx,
        &turn.context,
        &held.binding,
        &held.call,
        request_id,
        key,
    )
    .await?;
    let predecessor = held.call.turn_id;
    let mut next = turn.chain.clone();
    next.record(held.call, held.binding, outcome, Some(request_id))?;
    let batch = match held.continuation.get("batch") {
        Some(value) => {
            serde_json::from_value(value.clone()).map_err(|_| InferenceError::Storage)?
        }
        None => Batch {
            first: turn.chain.reads.len(),
            queued: Default::default(),
        },
    };
    checkpoint::clear_wait(&mut tx, attempt_id, request_id).await?;
    let first = batch.first;
    let progress = turn
        .dispatch(&mut tx, claim.lease.inference_id, key, next, batch, None)
        .await?;
    let status = match progress {
        Progress::ServiceSkill(..) | Progress::Desktop(_) => return Err(InferenceError::Forbidden),
        #[cfg(target_os = "linux")]
        Progress::File(..) => return Err(InferenceError::Forbidden),
        #[cfg(target_os = "linux")]
        Progress::Screenshot(_) | Progress::Media(_) => return Err(InferenceError::Forbidden),
        Progress::Deferred(_)
        | Progress::Probe(_)
        | Progress::Mail(_)
        | Progress::Process(_)
        | Progress::Children(_)
        | Progress::Input(_)
        | Progress::Question(_)
        | Progress::Summary(_) => return Err(InferenceError::Forbidden),
        Progress::Continue(chain) => {
            if claim.request.get("run_file").is_some() {
                turn.save_batch(
                    &mut tx,
                    claim.lease.inference_id,
                    claim.lease.attempt_id,
                    predecessor,
                    key,
                    &chain,
                    &Batch {
                        first,
                        queued: Default::default(),
                    },
                )
                .await?;
            }
            approval_checkpoint::locked(&mut tx, claim).await?;
            let wait = if claim.request.get("run_file").is_some()
                && let Context::Work { claim: work, .. } = &turn.context
                && let Some(receipt) = chain.reads.last()
            {
                checkpoint::process_wait(&mut tx, work, receipt).await?
            } else {
                None
            };
            if let Some(child) = wait {
                store
                    .park_process_in(&mut tx, &claim.lease, child)
                    .await
                    .map_err(|_| InferenceError::Storage)?;
                Resume::Waiting
            } else {
                Resume::Continue(predecessor, Box::new(chain))
            }
        }
        Progress::Waiting(request) => {
            store
                .park_tool_in(&mut tx, &claim.lease, request)
                .await
                .map_err(|_| InferenceError::Storage)?;
            Resume::Waiting
        }
    };
    tx.commit().await.map_err(|_| InferenceError::Storage)?;
    Ok(status)
}

/// Next action after committing the turn and releasing the database transaction.
pub(crate) enum Continuation {
    Desktop(Box<desktop::Pending>),
    #[cfg(target_os = "linux")]
    Screenshot(Box<screenshot::Pending>),
    Process(Box<process::Pending>),
    Summary(Box<summary::Pending>),
    Mail(Box<mail::Pending>),
    Probe(Box<probe::Pending>),
    Deferred(Box<PendingBatch>),
    #[cfg(target_os = "linux")]
    Media(Box<media::Pending>),
    Tools(Box<Chain>),
    Settled,
}

pub(crate) async fn commit_progress(
    store: &InferenceStore,
    pool: &PgPool,
    claim: &Claim,
    mut tx: sqlx::Transaction<'static, sqlx::Postgres>,
    progress: Progress,
) -> Result<Continuation, StoreError> {
    let outcome = match progress {
        Progress::Desktop(pending) => Continuation::Desktop(pending),
        #[cfg(target_os = "linux")]
        Progress::Screenshot(pending) => Continuation::Screenshot(pending),
        Progress::Process(pending) => Continuation::Process(pending),
        #[cfg(target_os = "linux")]
        Progress::Media(pending) => Continuation::Media(pending),
        Progress::Deferred(pending) => Continuation::Deferred(pending),
        Progress::Probe(pending) => Continuation::Probe(pending),
        Progress::Mail(pending) => Continuation::Mail(pending),
        Progress::Summary(pending) => Continuation::Summary(pending),
        Progress::Children(child) => {
            store.park_children_in(&mut tx, &claim.lease, child).await?;
            Continuation::Settled
        }
        Progress::Question(id) => {
            store.park_question_in(&mut tx, &claim.lease, id).await?;
            if !crate::app::work::questions::park(&mut tx, claim.lease.inference_id, id).await? {
                return Err(StoreError::LostLease);
            }
            Continuation::Settled
        }
        Progress::Input(input) => {
            store.park_input_in(&mut tx, &claim.lease, input).await?;
            Continuation::Settled
        }
        Progress::Waiting(request) => {
            store.park_tool_in(&mut tx, &claim.lease, request).await?;
            Continuation::Settled
        }
        Progress::ServiceSkill(chain, pending) => {
            let pool = pool.clone();
            tokio::spawn(async move { pending.commit(tx, &pool).await })
                .await
                .map_err(|_| StoreError::Conflict("Interrupted Service skill commit"))?
                .map_err(|e| StoreError::Admission(AdmissionError::Inference(e)))?;
            return Ok(Continuation::Tools(Box::new(chain)));
        }
        #[cfg(target_os = "linux")]
        Progress::File(chain, pending) => {
            tokio::spawn(async move {
                pending
                    .publish()
                    .await
                    .map_err(|e| StoreError::Admission(AdmissionError::Inference(e)))?;
                tx.commit().await.map_err(StoreError::from)
            })
            .await
            .map_err(|_| StoreError::Conflict("Interrupted Chat file commit"))??;
            return Ok(Continuation::Tools(Box::new(chain)));
        }
        Progress::Continue(chain) => Continuation::Tools(Box::new(chain)),
    };
    tx.commit().await?;
    Ok(outcome)
}

impl Continuation {
    pub(crate) async fn run(
        self,
        store: &InferenceStore,
        pool: &PgPool,
        encryption: Option<&Encryption>,
        claim: &Claim,
        request: &InferenceRequest,
        shutdown: &CancellationToken,
    ) -> Result<Option<Box<Chain>>, InferenceError> {
        let chain = match self {
            Self::Desktop(action) => {
                action
                    .run(store, pool, encryption, claim, request, shutdown)
                    .await?
            }
            #[cfg(target_os = "linux")]
            Self::Screenshot(action) => {
                action
                    .run(store, pool, encryption, claim, request, shutdown)
                    .await?
            }
            Self::Process(action) => action.run(store, pool, encryption, claim, shutdown).await?,
            Self::Deferred(action) => {
                action
                    .run(store, pool, encryption, claim, request, shutdown)
                    .await?
            }
            Self::Probe(action) => {
                return action
                    .run(store, pool, encryption, claim, request, shutdown)
                    .await;
            }
            Self::Mail(action) => {
                action
                    .run(store, pool, encryption, claim, request, shutdown)
                    .await?
            }
            #[cfg(target_os = "linux")]
            Self::Media(action) => {
                action
                    .run(store, pool, encryption, claim, request, shutdown)
                    .await?
            }
            Self::Summary(action) => action.run(store, pool, encryption, claim, shutdown).await?,
            Self::Tools(chain) => chain,
            Self::Settled => return Ok(None),
        };
        Ok(Some(chain))
    }
}
