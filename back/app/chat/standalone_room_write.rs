//! Admit the standalone plain Chat POST in one canonical transaction.

use galaris_agent::dialogue::human_scope_for_read;
use galaris_conversation::{chat_task_proposal, standalone_admission as queue};
use galaris_conversation::standalone_deep as deep;
use galaris_conversation::standalone_round::{NormalAdmission, admit_normal_with_attachments, attachment};
use galaris_database::{Error, Postgres, Settings, Transaction, query_scalar};
use galaris_i18n::{default_language, resolve_language};
use galaris_messenger::{
    standalone_room_read::{Message, native_chat_globally_enabled, native_owner},
    standalone_room_write::{self as journal, Target},
};
use serde::Deserialize;
use serde_json::Value;

use crate::{standalone_draft as draft, standalone_room_read::Caller};

type Tx<'a> = Transaction<'a, Postgres>;

pub const SEND_PRIVILEGES: &[&str] = &["CHAT_SEND"];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Submission {
    pub client_message_id: String,
    #[serde(default)]
    text: String,
    text_format: Option<String>,
    expected_deep: Option<bool>,
    #[serde(default)]
    language: String,
    topic_id: Option<String>,
    pub reply_to_message_id: Option<String>,
    #[serde(default)]
    task_requested: bool,
    reasoning_effort_override: Option<String>,
    draft_revision: Option<i64>,
    draft_file_keys: Option<Vec<String>>,
    #[serde(default)]
    resource_uris: Vec<String>,
    displayed_document_id: Option<String>,
    displayed_repository_id: Option<String>,
    document_focus: Option<Value>,
    process_editor_context: Option<Value>,
    #[serde(default)]
    document_editor: bool,
}

pub enum Rejection {
    Denied,
    ChatDisabled,
    AgentUnavailable,
    Invalid(&'static str),
    Unsupported,
    DraftUnavailable,
    Busy,
    IdConflict,
    ModeChanged(bool),
}

impl Submission {
    fn validate(&self, attachments: bool, deep_command: bool) -> Result<(), Rejection> {
        if self.language.chars().count()>10 || self.text.chars().count()>100_000 {
            return Err(Rejection::Invalid("Message or language exceeds its length limit."));
        }
        if !matches!(self.text_format.as_deref(), None | Some("composer" | "composer_with_topic")) {
            return Err(Rejection::Invalid("The message format is not recognized."));
        }
        if self.topic_id.is_some()
            || self.task_requested || self.reasoning_effort_override.is_some()
            || self.displayed_document_id.is_some()
            || self.displayed_repository_id.is_some() || self.document_focus.is_some()
            || self.process_editor_context.is_some() || self.document_editor
        {
            return Err(Rejection::Unsupported);
        }
        if !self.resource_uris.is_empty()
            && (!attachments || self.resource_uris.len() != 1
                || attachment::document_png_uri(&self.resource_uris[0]).is_none())
        {
            return Err(Rejection::Unsupported);
        }
        match (&self.draft_revision, &self.draft_file_keys) {
            (None, None) => {}
            (Some(revision), Some(keys)) if (0..=i64::from(i32::MAX)).contains(revision) && keys.is_empty() => {}
            _ => return Err(Rejection::Unsupported),
        }
        if self.text.trim().is_empty() {
            return Err(Rejection::Invalid("A message needs text or attachments."));
        }
        if self.text.contains('\0') {
            return Err(Rejection::Invalid("A message cannot contain a NUL character."));
        }
        // A standalone Deep command must be recognized at the actual start
        // of input. Never reinterpret other directives as ordinary text.
        let folded = self.text.to_lowercase();
        if (folded.contains("@deep") && (!deep_command || !self.resource_uris.is_empty()))
            || ["@task", "@eff", "@plan", "@exec", "@approve", "@standard", "@high", "@topic"]
            .iter().any(|directive| folded.contains(*directive))
        {
            return Err(Rejection::Unsupported);
        }
        Ok(())
    }
}

/// Drafts preserve unsent input even if the agent or its connection is
/// unavailable. This matches the private composer guard, not send admission.
pub async fn authorize_draft(
    db: &mut Tx<'_>, caller: &Caller<'_>, room: &str,
) -> Result<Result<(), Rejection>, Error> {
    if !caller.codes.iter().any(|code| code == "CHAT_SEND") {
        return Ok(Err(Rejection::Denied));
    }
    let Some(owner) = native_owner(db, caller.user, room).await? else {
        return Ok(Err(Rejection::Denied));
    };
    if human_scope_for_read(db, caller.user, caller.codes).await?.binary_search(&owner.agent_id).is_err() {
        return Ok(Err(Rejection::Denied));
    }
    if !native_chat_globally_enabled(db).await? {
        return Ok(Err(Rejection::ChatDisabled));
    }
    Ok(Ok(()))
}

/// Caller holds its live CHAT_SEND grant. The direct owner and its human
/// dialogue authority are verified in the same transaction before any write.
pub async fn lock_owner(
    db: &mut Tx<'_>, caller: &Caller<'_>, room: &str,
) -> Result<Result<Target, Rejection>, Error> {
    if !caller.codes.iter().any(|code| code == "CHAT_SEND") {
        return Ok(Err(Rejection::Denied));
    }
    let Some(target) = journal::lock_target(db, caller.user, room).await? else {
        return Ok(Err(Rejection::Denied));
    };
    let allowed = human_scope_for_read(db, caller.user, caller.codes).await?;
    if allowed.binary_search(&target.agent).is_err() {
        return Ok(Err(Rejection::Denied));
    }
    if !native_chat_globally_enabled(db).await? {
        return Ok(Err(Rejection::ChatDisabled));
    }
    if !target.active {
        return Ok(Err(Rejection::AgentUnavailable));
    }
    Ok(Ok(target))
}

/// Stop never requires the agent to accept new work, but still verifies the
/// live human role, room membership and current canonical identities.
pub async fn lock_deep_stop_owner(
    db: &mut Tx<'_>, caller: &Caller<'_>, room: &str,
) -> Result<Result<Target, Rejection>, Error> {
    if let Err(fault) = authorize_draft(db, caller, room).await? {
        return Ok(Err(fault));
    }
    Ok(journal::lock_target(db, caller.user, room).await?.ok_or(Rejection::Denied))
}

async fn language(db: &mut Tx<'_>, user: i32, requested: &str) -> Result<&'static str, Error> {
    let default: Option<Option<String>> = query_scalar(
        "SELECT value FROM public.params WHERE name='DEFAULT_LANGUAGE'",
    ).fetch_optional(&mut **db).await?;
    let preferred: Option<String> = query_scalar(
        "SELECT language FROM public.users WHERE id=$1",
    ).bind(user).fetch_one(&mut **db).await?;
    Ok(resolve_language(preferred.as_deref(), Some(requested), default_language(default.flatten().as_deref())).code())
}

pub async fn submit(
    db: &mut Tx<'_>, settings: &Settings, caller: Caller<'_>, family: &str, room: &str, input: Submission,
) -> Result<Result<Message, Rejection>, Error> {
    submit_inner(db, settings, caller, family, room, input, None, None, None).await
}

pub async fn submit_with_attachments(
    db: &mut Tx<'_>, settings: &Settings, caller: Caller<'_>, family: &str, room: &str, input: Submission,
    role: Option<i32>, resolver: &dyn attachment::Resolver,
) -> Result<Result<Message, Rejection>, Error> {
    submit_inner(db, settings, caller, family, room, input, role, Some(resolver), None).await
}

pub async fn submit_with_deep(
    db: &mut Tx<'_>, settings: &Settings, caller: Caller<'_>, family: &str, room: &str, input: Submission,
    role: Option<i32>, resolver: &dyn attachment::Resolver, runtime: &deep::Runtime,
) -> Result<Result<Message, Rejection>, Error> {
    submit_inner(db, settings, caller, family, room, input, role, Some(resolver), Some(runtime)).await
}

enum Admission {
    Plain(queue::Plan),
    LeaveDeep(queue::ExitPlan),
    Deep(deep::Plan),
}

async fn submit_inner(
    db: &mut Tx<'_>, settings: &Settings, caller: Caller<'_>, family: &str, room: &str, input: Submission,
    role: Option<i32>, resolver: Option<&dyn attachment::Resolver>, runtime: Option<&deep::Runtime>,
) -> Result<Result<Message, Rejection>, Error> {
    let target = match lock_owner(db, &caller, room).await? {
        Ok(target) => target,
        Err(fault) => return Ok(Err(fault)),
    };
    let bare_deep = queue::bare_deep_command(&input.text);
    let deep_command = bare_deep || (runtime.is_some() && deep::command(&input.text).is_some());
    if let Err(fault) = input.validate(resolver.is_some() && role.is_some(), deep_command) {
        return Ok(Err(fault));
    }
    let raw = (input.text.as_str(), input.text_format.as_deref());
    let plain = if input.text_format.is_some() { (input.text.trim(), Some("standard")) } else { raw };
    // Resolve immutable receipts before doing anything with today's mode,
    // including replay of old Composer receipts that omitted expected_deep.
    let (preferred, alternate) = if deep_command || input.expected_deep == Some(true) {
        (raw, plain)
    } else { (plain, raw) };
    let reply = if let Some(message) = input.reply_to_message_id.as_deref() {
        let Some(remote) = journal::resolve_reply(db, &target, message).await? else {
            return Ok(Err(Rejection::Invalid("The replied-to message is inaccessible.")));
        };
        Some(remote)
    } else {
        None
    };
    let mut existing = journal::existing(db, &target, &input.client_message_id, preferred.0, reply.as_deref(),
        preferred.1, input.expected_deep, &input.resource_uris).await?;
    if matches!(existing, journal::Existing::Conflict) && !deep_command && preferred != alternate {
        existing = journal::existing(db, &target, &input.client_message_id, alternate.0, reply.as_deref(),
            alternate.1, input.expected_deep, &input.resource_uris).await?;
    }
    match existing
    {
        journal::Existing::Receipt(id) => return Ok(Ok(journal::receipt(db, &target, id).await?)),
        journal::Existing::Conflict => return Ok(Err(Rejection::IdConflict)),
        journal::Existing::Missing => {}
    }
    if journal::has_pending_interaction(db, &target).await? {
        return Ok(Err(Rejection::Unsupported));
    }
    let current_deep = deep::enabled(db, room).await?;
    let plan = if bare_deep && (current_deep || runtime.is_none()) {
        match queue::prepare_deep_exit(db, room, input.expected_deep).await? {
            queue::DeepExit::Allowed(plan) => Admission::LeaveDeep(plan),
            queue::DeepExit::ModeChanged(enabled) => return Ok(Err(Rejection::ModeChanged(enabled))),
            queue::DeepExit::Unavailable => return Ok(Err(Rejection::Unsupported)),
        }
    } else if let Some(runtime) = runtime.filter(|_| current_deep || deep_command) {
        if !input.resource_uris.is_empty() || reply.is_some() {
            return Ok(Err(Rejection::Unsupported));
        }
        match deep::prepare(db, runtime, &target, role, raw.0, input.expected_deep).await? {
            deep::Admission::Ready(plan) => Admission::Deep(plan),
            deep::Admission::ModeChanged(enabled) => return Ok(Err(Rejection::ModeChanged(enabled))),
            deep::Admission::Unsupported => return Ok(Err(Rejection::Unsupported)),
            deep::Admission::Busy => return Ok(Err(Rejection::Busy)),
        }
    } else {
        match queue::prepare_plain(db, room, caller.user, input.expected_deep).await? {
            queue::Gate::Plain(plan) => Admission::Plain(plan),
            queue::Gate::ModeChanged(enabled) => return Ok(Err(Rejection::ModeChanged(enabled))),
            queue::Gate::Unsupported => return Ok(Err(Rejection::Unsupported)),
        }
    };
    let (text, format) = if matches!(&plan, Admission::Plain(_)) { plain } else { raw };
    let draft_scope = draft::Scope { user: caller.user, room, family };
    let submitted_draft = if let Some(revision) = input.draft_revision {
        let revision = revision as i32;
        match draft::verify_submitted_text(db, draft_scope, revision, &input.client_message_id,
            resolver.is_some(), &input.resource_uris).await?
        {
            Ok(disposition) => Some((revision, disposition)),
            Err(_) => return Ok(Err(Rejection::DraftUnavailable)),
        }
    } else {
        None
    };
    let language = language(db, caller.user, &input.language).await?;
    let contact = journal::observe_contact(db, &target, settings).await?;
    let Some(message) = journal::insert_text(db, &target, journal::InboundText {
        client: &input.client_message_id,
        text,
        reply: reply.as_deref(),
        language,
        format,
        expected_deep: input.expected_deep,
        resource_uris: &input.resource_uris,
    }, contact.as_deref()).await? else {
        // A writer on a different room sharing this Connection may have won
        // this client ID. The caller rolls back all tentative Contact writes.
        return Ok(Err(Rejection::IdConflict));
    };
    let deep_message = matches!(&plan, Admission::LeaveDeep(_) | Admission::Deep(_));
    let round = match plan {
        Admission::Plain(plan) => Some(queue::admit_plain(
            db, plan, &message, target.room_topic.as_deref(), contact.as_deref(), language,
        ).await?),
        Admission::LeaveDeep(plan) => {
            queue::admit_deep_exit(db, plan, &message).await?;
            None
        }
        Admission::Deep(plan) => {
            deep::admit(db, plan, &message).await?;
            None
        }
    };
    journal::mark_admitted(db, &target, &message).await?;
    if deep_message {
        galaris_conversation::standalone_deep_events::input(db, room, &message).await?;
    }
    // Admission of this specialized worker and the exact normal model profile
    // are part of the journal transaction. Rejection must not return a FROZEN
    // receipt or consume the browser's draft.
    if let Some(round) = &round {
        if chat_task_proposal::is_task_intent(text) {
            let Some(role) = role.filter(|_| !family.is_empty() && reply.is_none() && input.resource_uris.is_empty()) else {
                return Ok(Err(Rejection::Unsupported));
            };
            match chat_task_proposal::admit(db, settings, &target, round, &message, role).await? {
                chat_task_proposal::Admission::Admitted => {}
                chat_task_proposal::Admission::Busy => return Ok(Err(Rejection::Busy)),
                chat_task_proposal::Admission::NotLiteral | chat_task_proposal::Admission::Unsupported => {
                    return Ok(Err(Rejection::Unsupported));
                }
            }
        } else {
            match admit_normal_with_attachments(db, round, &message, role, resolver).await? {
                NormalAdmission::Admitted => {}
                NormalAdmission::Unsupported => return Ok(Err(Rejection::Unsupported)),
                NormalAdmission::Busy => return Ok(Err(Rejection::Busy)),
            }
        }
    }
    match submitted_draft {
        Some((revision, draft::Submitted::Saved)) => {
            draft::clear_sent_text(db, draft_scope, revision, &input.client_message_id).await?;
        }
        Some((_, draft::Submitted::Local)) => {
            draft::acknowledge_local_text(db, draft_scope, &input.client_message_id).await?;
        }
        _ => {}
    }
    if let Some(round) = &round {
        galaris_conversation::standalone_events::notify_message(db, room, round, &message, false).await?;
    }
    Ok(Ok(journal::receipt(db, &target, message).await?))
}
