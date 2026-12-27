//! Durable approvals and account-scoped decisions for native actions.
//!
//! The caller owns the transaction, the authenticated agent context and lease,
//! and the matching Work or Conversation checkpoint. The human decision and the
//! subsequent consumption are independent transitions in that scope.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{FromRow, Postgres, Transaction};
use uuid::Uuid;

use crate::{
    app::harness::contracts::InferenceError,
    app::services::authorization_read::notifications,
    core::{authorize, params::crypto::Encryption},
};

use super::{
    Binding, DirectoryRead, DirectoryReadOutcome, PolicyMode, PolicyScope, PolicySource, TeamList,
    lock_internal_execute, lock_policy_for,
    members::{self, TeamMembers},
};

mod action;
pub(crate) mod dispatch;
pub(crate) mod principal;
pub(crate) use action::Action;
mod answer;
mod configuration;
mod generation;
pub(crate) use generation::generation;
pub(crate) mod inspection;
use crate::app::services::native_capabilities::Inspection;
use crate::app::services::native_capabilities::search;
use crate::app::work::inference::tool_effects::service_skill;
mod history;
mod inactive;
pub(crate) mod native;
mod remember;
#[cfg(test)]
mod tests;

#[cfg(test)]
use answer::answer_once;
pub(crate) use answer::{answer, lock_human_privilege};
pub(crate) use history::{HumanDecision, matches_human_history};
pub(crate) use inactive::{
    InactiveStatus, can_cancel, cancel_unconsumed, cancelled_history, inactive_status,
};
pub(crate) use remember::{
    can_remember, lock_remember_service, remembered_work_choice, revoke_stale_remembered,
};

const RUNTIME: &str = "internal";
const SOURCE: &str = "mcp";
const KIND: &str = "tool";
const FINGERPRINT_DOMAIN: &[u8] = b"galaris-action-v1:";
const OPEN: &[&str] = &["pending", "approved", "executing", "outcome_unknown"];

type Tx<'a> = Transaction<'a, Postgres>;

#[derive(Clone, Copy)]
pub(crate) struct DeepContext {
    pub(crate) session_id: Uuid,
    pub(crate) submission_id: Uuid,
    pub(crate) room_id: Uuid,
    pub(crate) requester_user_id: i32,
}

#[derive(Clone, Copy)]
pub(crate) enum ApprovalContext {
    Deep(DeepContext),
    Principal {
        token_id: i32,
        token_hash: [u8; 32],
    },
    Work {
        work_id: Uuid,
        run_id: Uuid,
        turn_id: Uuid,
        call_hash: [u8; 32],
        requester_user_id: i32,
    },
}

impl From<DeepContext> for ApprovalContext {
    fn from(deep: DeepContext) -> Self {
        Self::Deep(deep)
    }
}

impl ApprovalContext {
    fn file_origin(self) -> Result<(crate::app::file_share::creation::Origin, i32), InferenceError> {
        use crate::app::file_share::creation::Origin;
        match self {
            Self::Deep(c) => Ok((Origin::Deep(c.submission_id), c.requester_user_id)),
            Self::Work {work_id, requester_user_id, ..} => Ok((Origin::Work(work_id), requester_user_id)),
            _ => Err(InferenceError::Forbidden),
        }
    }

    fn identity(self) -> Result<String, InferenceError> {
        match self {
            Self::Principal { token_id, .. } if token_id > 0 => Ok(format!("principal:{token_id}")),
            Self::Deep(c)
                if c.requester_user_id > 0
                    && ![c.session_id, c.submission_id, c.room_id]
                        .iter()
                        .any(Uuid::is_nil) =>
            {
                Ok(format!(
                    "deep:{}:submission:{}",
                    c.session_id, c.submission_id
                ))
            }
            Self::Work {
                work_id,
                run_id,
                turn_id,
                requester_user_id,
                ..
            } if requester_user_id > 0 && ![work_id, run_id, turn_id].iter().any(Uuid::is_nil) => {
                Ok(format!("work:{work_id}"))
            }
            _ => Err(InferenceError::Forbidden),
        }
    }

    fn snapshot(self) -> Value {
        match self {
            Self::Principal {
                token_id,
                token_hash,
            } => json!({"token_id":token_id,"token_hash":hex::encode(token_hash)}),
            Self::Deep(context) => json!({
                "room": context.room_id, "workspace": "", "requester": context.requester_user_id,
                "submission": context.submission_id,
            }),
            Self::Work {
                work_id,
                run_id,
                turn_id,
                requester_user_id,
                call_hash,
            } => json!({
                "work_id":work_id,"run_id":run_id,"turn_id":turn_id,"requester":requester_user_id,
                "call_hash":hex::encode(call_hash)
            }),
        }
    }
}

#[derive(Clone)]
pub(crate) struct DirectoryApprovalProposal {
    pub(crate) agent_id: i32,
    pub(crate) operation_id: Uuid,
    pub(crate) context: ApprovalContext,
    pub(crate) scope: PolicyScope,
    pub(crate) arguments: DirectoryApprovalInput,
}

#[derive(Clone)]
pub(crate) enum DirectoryApprovalInput {
    Connected(crate::app::services::external_mcp::deep::Operation, Value, [u8;32]),
    Console(crate::app::services::native_capabilities::console::Operation, Value, [u8; 32]),
    Browser(&'static crate::app::services::native_capabilities::Tool, Value, Option<[u8; 32]>),
    SearchWeb(Value),
    Mail(crate::bridge::mail::agent::Proposal),
    List(TeamList),
    Members(TeamMembers),
    Agents(crate::app::agent::directory::AgentList),
    CreateFile(Value),
    Inspect(Inspection, Value),
    Service(super::super::service_change::Request),
    AgentAdmin(super::super::agent_admin_request::AgentAdminRequest),
}

impl DirectoryApprovalInput {
    // Classification only. The Work grant and Skills delegation are checked
    // independently on admission, on dispatch and on every receipt replay.
    pub(crate) fn service_skill(&self) -> Option<(&str, &Value)> {
        let Self::CreateFile(args) = self else { return None };
        let path = args.get("path")?.as_str()?;
        path.starts_with("galaris://skill/").then_some((path, args))
    }

    fn value(&self) -> Result<Value, InferenceError> {
        match self {
            Self::Mail(item)=>serde_json::to_value(item),
            Self::Connected(_, value, _) | Self::Console(_, value, _) | Self::Browser(_, value, _) | Self::SearchWeb(value) | Self::Inspect(_, value) | Self::CreateFile(value) => return Ok(value.clone()),
            Self::Service(change) => return Ok(change.args.clone()),
            Self::AgentAdmin(change) => return Ok(change.arguments.clone()),
            Self::List(arguments) => {
                arguments.validate()?;
                serde_json::to_value(arguments)
            }
            Self::Agents(arguments) => {
                arguments.validate()?;
                serde_json::to_value(arguments)
            }
            Self::Members(arguments) => {
                arguments.validate()?;
                serde_json::to_value(arguments)
            }
        }
        .map_err(|_| InferenceError::Storage)
    }

    pub(super) async fn execute(
        &self,
        db: &mut Tx<'_>,
        binding: Binding,
    ) -> Result<DirectoryReadOutcome, InferenceError> {
        match self {
            Self::Connected(..) | Self::Console(..) | Self::Browser(..) | Self::SearchWeb(_) | Self::Mail(_) | Self::Inspect(..) | Self::Service(_) | Self::AgentAdmin(_) | Self::CreateFile(_) => {
                Err(InferenceError::Forbidden)
            }
            Self::List(arguments) => binding
                .list(db, arguments.clone())
                .await
                .map(DirectoryReadOutcome::Page),
            Self::Agents(arguments) => crate::app::agent::directory::list(db, arguments.clone())
                .await
                .map(DirectoryReadOutcome::Page),
            Self::Members(arguments) => members::list(db, arguments.clone()).await,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ApprovalStatus {
    Pending,
    Approved,
    Completed,
    Closed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ApprovalRequest {
    pub(crate) id: Uuid,
    pub(crate) status: ApprovalStatus,
    pub(crate) proof: Option<ApprovalProof>,
}

/// Authenticated original identity carried inside the sealed Deep wait.
#[derive(Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
pub(crate) struct ApprovalProof([u8; 32]);

impl std::fmt::Debug for ApprovalProof {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("ApprovalProof")
    }
}

impl ApprovalProof {
    fn new(
        encryption: &Encryption,
        proposal: &DirectoryApprovalProposal,
        request_id: Uuid,
        owner: &Owner,
        configuration_fingerprint: &str,
    ) -> Result<Self, InferenceError> {
        let mut payload = json!({
            "request_id": request_id, "agent_id": proposal.agent_id, "operation_id": proposal.operation_id,
            "approver_user_id": owner.user_id, "policy_version": owner.authorization_version,
            "service_id": proposal.scope.service_id, "connection_id": proposal.scope.connection_id,
            "arguments": proposal.arguments.value()?, "configuration_fingerprint": configuration_fingerprint,
        });
        match proposal.context {
            ApprovalContext::Deep(context) => {
                payload["session_id"] = json!(context.session_id);
                payload["submission_id"] = json!(context.submission_id);
                payload["room_id"] = json!(context.room_id);
                payload["requester_user_id"] = json!(context.requester_user_id);
            }
            context @ ApprovalContext::Principal { .. } => {
                payload["principal"] = context.snapshot()
            }
            context @ ApprovalContext::Work { .. } => payload["work"] = context.snapshot(),
        }
        let data = canonical(&payload)?;
        let domain: &[u8] = match proposal.read() {
            Action::Console(op) => op.tool().name.as_bytes(),
            Action::Connected(op) => op.name().as_bytes(),
            Action::Browser(tool) => tool.name.as_bytes(),
            Action::SearchWeb => b"galaris-search-web-proof/v1:",
            Action::MailProcess=>b"galaris-mail-processing-proof/v1:",
            Action::MailChange(op)=>op.tool().name.as_bytes(),
            Action::List => b"galaris-team-list-approval-proof/v1:",
            Action::Members => b"galaris-team-members-approval-proof/v1:",
            Action::Agents => b"galaris-agent-list-approval-proof/v1:",
            Action::Service(item) => item.tool().name.as_bytes(),
            Action::Change(item) => item.proof(),
            Action::Inspect(Inspection::Round) => b"galaris-chat-round-proof/v1:",
            Action::Inspect(Inspection::Media) => b"galaris-media-lookup-proof/v1:",
            Action::Inspect(Inspection::Voice) => b"galaris-voice-turn-proof/v1:",
            Action::Inspect(Inspection::Incident) => b"galaris-incident-proof/v1:",
            Action::Inspect(Inspection::Incidents) => b"galaris-incidents-proof/v1:",
            Action::Inspect(Inspection::Call) => b"galaris-llm-call-proof/v1:",
            Action::Inspect(Inspection::Calls) => b"galaris-llm-calls-proof/v1:",
            Action::SetHarness => b"galaris-agent-harness-set-proof/v1:",
            Action::CreateFile => b"galaris-file-create-proof/v1:",
            Action::ResetHarness => b"galaris-agent-harness-reset-proof/v1:",
        };
        Ok(Self(encryption.authenticate(domain, data.as_bytes())))
    }
}

pub(crate) enum ApprovalOutcome {
    Pending,
    Closed,
    Completed(String),
    CompletedMissing,
}

struct Owner {
    user_id: i32,
    authorization_version: i32,
}

/// Acquire the owner lock before acquiring a shared Agent lock for a Deep
/// lease. Two rooms of the same agent can propose at the same time.
pub(crate) async fn lock_approval_owner(
    db: &mut Tx<'_>,
    agent_id: i32,
) -> Result<(), InferenceError> {
    lock_owner(db, agent_id).await.map(|_| ())
}

async fn lock_owner(db: &mut Tx<'_>, agent_id: i32) -> Result<Owner, InferenceError> {
    let (user_id, authorization_version) = crate::app::agent::lock_approval_owner(db, agent_id)
        .await
        .map_err(storage)?
        .ok_or(InferenceError::Forbidden)?;
    // Serialize the per-user pending quota while allowing concurrent Chat readers.
    lock_quota(db, user_id).await.map_err(storage)?;
    let active = crate::core::user::lock_active(db, user_id)
        .await
        .map_err(storage)?;
    if active.is_none() {
        return Err(InferenceError::Forbidden);
    }
    Ok(Owner { user_id, authorization_version })
}

pub(in crate::app::services) async fn lock_quota(
    db: &mut sqlx::PgConnection,
    owner: i32,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "SELECT pg_advisory_xact_lock(hashtextextended('galaris-service-approval-owner:' || $1::integer::text, 0))",
    )
    .bind(owner)
    .execute(db)
    .await?;
    Ok(())
}

struct Snapshot {
    browser_plan: Option<Box<crate::app::browser::session::Plan>>,
    search_plan: Option<Box<search::Plan>>,
    inspection_content: Option<String>,
    missing_reference: bool,
    owner: Owner,
    context_key: String,
    operation_key: String,
    arguments: String,
    fingerprint: String,
    configuration_fingerprint: String,
    remember_fingerprint: String,
    label: String,
    mode: PolicyMode,
    policy_source: &'static str,
}

struct Identity {
    context_key: String,
    operation_key: String,
    arguments: String,
}

impl DirectoryApprovalProposal {
    pub(crate) fn service_skill(&self) -> Option<(&str, &Value)> {
        self.arguments.service_skill()
    }

    fn file_change(&self) -> Option<(Option<crate::app::services::native_capabilities::FileChange>, &Value)> {
        use crate::app::{file_share::tools, services::native_capabilities::ServiceChange};
        match &self.arguments {
            DirectoryApprovalInput::CreateFile(args) if self.service_skill().is_none() && tools::connected_creation(args) =>
                Some((None, args)),
            DirectoryApprovalInput::Service(request) if tools::connected_change(&request.args) => {
                let ServiceChange::File(op) = request.op else {return None};
                Some((Some(op), &request.args))
            }
            _ => None,
        }
    }

    pub(crate) fn overwrite_copy(&self) -> bool {
        matches!(self.file_change(),
            Some((Some(crate::app::services::native_capabilities::FileChange::Copy), args))
                if args["overwrite"] == true)
    }

    pub(crate) async fn copy_plan(
        &self, db: &mut Tx<'_>, key: &Encryption,
    ) -> Result<crate::app::file_share::tools::Change, InferenceError> {
        if !self.overwrite_copy() {
            return Err(InferenceError::Forbidden);
        }
        let (op, args) = self.file_change().ok_or(InferenceError::Forbidden)?;
        let (_, requester) = self.context.file_origin()?;
        let checked = Box::pin(snapshot(db, key, self)).await?;
        if checked.missing_reference || checked.mode == PolicyMode::Disabled {
            return Err(InferenceError::Forbidden);
        }
        Box::pin(crate::app::file_share::tools::Change::prepare(
            db, self.agent_id, requester, op, args, key,
        )).await
    }

    pub(crate) fn bind_copy(&mut self, observation: Value) -> Result<(), InferenceError> {
        if !self.overwrite_copy() {
            return Err(InferenceError::Forbidden);
        }
        let DirectoryApprovalInput::Service(request) = &mut self.arguments else {
            return Err(InferenceError::Forbidden);
        };
        request.copy_observation = Some(observation);
        Ok(())
    }

    pub(crate) fn dispatch(&self) -> bool {
        self.read().dispatch() || self.service_skill().is_some() || self.file_change().is_some()
    }

    pub(crate) fn read(&self) -> Action {
        match &self.arguments {
            DirectoryApprovalInput::Connected(op, _, _) => Action::Connected(*op),
            DirectoryApprovalInput::Console(op, _, _) => Action::Console(*op),
            DirectoryApprovalInput::Browser(tool, _, _) => Action::Browser(tool),
            DirectoryApprovalInput::SearchWeb(_) => Action::SearchWeb,
            DirectoryApprovalInput::Mail(item)=>match item.operation(){crate::app::services::native_capabilities::mail::Read::Change(op)=>Action::MailChange(op),_=>Action::MailProcess},
            DirectoryApprovalInput::List(_) => Action::List,
            DirectoryApprovalInput::Members(_) => Action::Members,
            DirectoryApprovalInput::Agents(_) => Action::Agents,
            DirectoryApprovalInput::Inspect(op, _) => Action::Inspect(*op),
            DirectoryApprovalInput::CreateFile(_) => Action::CreateFile,
            DirectoryApprovalInput::Service(change) => Action::Service(change.op),
            DirectoryApprovalInput::AgentAdmin(change) => change.action,
        }
    }

    fn identity(&self, encryption: &Encryption) -> Result<Identity, InferenceError> {
        let context = self.context;
        if (matches!(
            self.read(),
            Action::Inspect(_)
                | Action::SetHarness
                | Action::ResetHarness
                | Action::Change(_)
        ) && matches!(context, ApprovalContext::Deep(_)))
            || (matches!(self.read(),Action::MailProcess|Action::MailChange(_)) && matches!(context,ApprovalContext::Deep(_)))
            || (self.read()==Action::CreateFile && matches!(context,ApprovalContext::Principal { .. }))
            || (matches!(self.read(), Action::Connected(_)) && !matches!(context, ApprovalContext::Deep(_)))
            || (matches!(self.read(), Action::Browser(_))
                && !matches!(context, ApprovalContext::Work { .. }))
            || (matches!(self.read(), Action::Console(_) | Action::SearchWeb) && matches!(context, ApprovalContext::Principal { .. }))
            || self.agent_id <= 0
            || self.operation_id.is_nil()
            || self.scope.connection_id <= 0
            || self.scope.service_id <= 0
        {
            return Err(InferenceError::Forbidden);
        }
        let context_key = context.identity()?;
        let arguments = canonical(&self.arguments.value()?)?;
        let operation_key = fingerprint(
            encryption,
            &json!([
                self.agent_id,
                RUNTIME,
                context_key,
                self.operation_id,
                SOURCE,
                KIND,
                self.read().name(),
                self.scope.connection_id,
            ]),
        )?;
        Ok(Identity {
            context_key,
            operation_key,
            arguments,
        })
    }
}

impl Snapshot {
    fn new(
        encryption: &Encryption,
        proposal: &DirectoryApprovalProposal,
        identity: Identity,
        owner: Owner,
        mode: PolicyMode,
        source: PolicySource,
        configuration: configuration::AgentConfiguration,
    ) -> Result<Self, InferenceError> {
        let context = proposal.context;
        let Identity {
            context_key,
            operation_key,
            arguments,
        } = identity;
        let context_snapshot = context.snapshot();
        let reason = match proposal.read() {
            Action::Console(op) => op.tool().description,
            Action::Connected(op) => op.description(),
            Action::Browser(tool) => tool.description,
            Action::SearchWeb => search::SEARCH_WEB.description,
            Action::List => {
                "Read the shared team directory without granting access or changing memberships"
            }
            Action::Members => {
                "Read current team memberships without granting access or changing them"
            }
            Action::Agents => "Read a page of the public professional agent directory",
            Action::MailProcess=>"Allow access to one INBOX message without permission to send",
            Action::MailChange(op)=>op.tool().description,
            Action::Service(item) => item.tool().description,
            Action::Change(item) => item.tool().description,
            Action::Inspect(item) => item.tool().description,
            Action::SetHarness => "Select an existing Harness for one managed agent",
            Action::CreateFile if proposal.service_skill().is_some() => {
                "Create the requested shared Service skill without replacing an existing package"
            }
            Action::CreateFile if proposal.file_change().is_some() => "Create a file in the selected folder without replacing an existing file",
            Action::CreateFile => "Create a private document for this agent",
            Action::ResetHarness => "Restore an embedded Harness for one managed agent",
        };
        let snapshot = json!({
            "tool": configuration.tool, "params": configuration.params, "classification": "enabled",
            "reason": reason,
        });
        let mut reminder = snapshot.clone();
        // The second fingerprint also supports the 24-hour denial check. Keep the
        // requester, Work and run stable across provider call IDs. The exact
        // turn and call hash remain mandatory on every grant and receipt.
        reminder["context"] = match context {
            ApprovalContext::Work {
                work_id,
                run_id,
                requester_user_id,
                ..
            } => json!({"work_id":work_id,"run_id":run_id,"requester":requester_user_id}),
            ApprovalContext::Deep(_) | ApprovalContext::Principal { .. } => {
                context_snapshot.clone()
            }
        };
        let mut configuration_snapshot = snapshot;
        // A shared reference's pre-image must stay equal up to dispatch.
        // Completed receipts validate the post-image instead. The extra
        // fingerprint also fences a change of policy before human review.
        let mut missing_reference = false;
        if matches!(proposal.read(), Action::Change(_) | Action::Service(_)) {
            let row = configuration_snapshot["tool"]["delegation"]
                .as_object_mut()
                .and_then(|d| d.remove("reference_before"))
                .ok_or(InferenceError::Forbidden)?;
            missing_reference = if let Action::Change(op) = proposal.read()
                && !op.account()
            {
                !op.creation() && row.is_null()
            } else {
                row["eligible"] != true
            };
        }
        configuration_snapshot["context_snapshot"] = context_snapshot;
        configuration_snapshot["runtime_grant"] = Value::Null;
        if generation::applies(proposal) {
            // The detached worker must reconstruct this same configuration.
            // Keep the live delegation in the second fingerprint as well.
            configuration_snapshot = generation::configuration(
                context, mode, source, &configuration_snapshot,
            )?;
        }
        Ok(Self {
            browser_plan: None,
            search_plan: None,
            inspection_content: None,
            missing_reference,
            owner,
            context_key,
            operation_key,
            fingerprint: fingerprint_bytes(encryption, &arguments),
            arguments,
            configuration_fingerprint: fingerprint(encryption, &configuration_snapshot)?,
            remember_fingerprint: fingerprint(encryption, &reminder)?,
            label: configuration.label,
            mode,
            policy_source: match source {
                PolicySource::Connection => "connection",
                PolicySource::Tool => "tool",
                PolicySource::Software => "software",
            },
        })
    }

    fn mode(&self) -> &'static str {
        match self.mode {
            PolicyMode::Enabled => "enabled",
            PolicyMode::Ask => "ask",
            PolicyMode::Disabled => "disabled",
        }
    }

    fn request(
        &self,
        encryption: &Encryption,
        proposal: &DirectoryApprovalProposal,
        id: Uuid,
        status: ApprovalStatus,
    ) -> Result<ApprovalRequest, InferenceError> {
        Ok(ApprovalRequest {
            id,
            status,
            proof: Some(ApprovalProof::new(
                encryption,
                proposal,
                id,
                &self.owner,
                &self.configuration_fingerprint,
            )?),
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Purpose {
    Execute,
    VerifyReceipt,
}

async fn snapshot(
    db: &mut Tx<'_>,
    encryption: &Encryption,
    proposal: &DirectoryApprovalProposal,
) -> Result<Snapshot, InferenceError> {
    snapshot_for(db, encryption, proposal, Purpose::Execute).await
}

async fn snapshot_for(
    db: &mut Tx<'_>,
    encryption: &Encryption,
    proposal: &DirectoryApprovalProposal,
    purpose: Purpose,
) -> Result<Snapshot, InferenceError> {
    let identity = proposal.identity(encryption)?;
    if let ApprovalContext::Principal {
        token_id,
        token_hash,
    } = proposal.context
    {
        principal::lock_token(db, proposal.agent_id, token_id, Some(token_hash)).await?;
    }
    // A Work can publish receipts while another agent of the same manager
    // lists shared resources. Pin the assignment and its version for that
    // read, without taking a write lock on the agent or reserving quota.
    let checking_work = purpose == Purpose::VerifyReceipt
        && matches!(proposal.context, ApprovalContext::Work { .. });
    let mut owner = if checking_work {
        let user_id = crate::app::agent::lock_active_manager(db, proposal.agent_id)
            .await.map_err(storage)?.ok_or(InferenceError::Forbidden)?;
        let authorization_version = crate::app::agent::lock_authorization_version(db, proposal.agent_id)
            .await.map_err(storage)?.ok_or(InferenceError::Forbidden)?;
        Owner { user_id, authorization_version }
    } else {
        lock_owner(db, proposal.agent_id).await?
    };
    lock_internal_execute(db).await?;
    let (scope, mode, source) = super::proposal_policy(db,proposal).await?;
    if scope != proposal.scope {
        return Err(InferenceError::Forbidden);
    }
    let mut inspection_content = None;
    let mut browser_plan = None;
    let mut search_plan = None;
    let mut configuration = if let DirectoryApprovalInput::Mail(mail)=&proposal.arguments{
        if let ApprovalContext::Work{requester_user_id,..}=proposal.context && requester_user_id!=owner.user_id{
            return Err(InferenceError::Forbidden);
        }
        Box::pin(mail.validate(db,encryption,proposal.agent_id)).await?;
        // Only a signed SMTP snapshot may designate another reviewer.
        // The Work requester must still be the current agent owner above.
        if let Some(reviewer) = mail.delegate {
            // A and B can review each other's submissions. Never wait for
            // the opposite lock while holding the manager's quota lock.
            if !checking_work && !sqlx::query_scalar::<_,bool>(
                "SELECT pg_try_advisory_xact_lock(hashtextextended('galaris-service-approval-owner:' || $1::integer::text, 0))"
            ).bind(reviewer).fetch_one(&mut **db).await.map_err(storage)? {
                return Err(InferenceError::Unavailable("Mail approver is busy."));
            }
            owner.user_id = reviewer;
        }
        configuration::AgentConfiguration{
            label:"Mail".to_owned(),tool:json!({"config":mail.configuration,"receipt":mail.receipt}),params:Default::default()
        }
    } else if let DirectoryApprovalInput::Connected(op, args, expected) = &proposal.arguments {
        let ApprovalContext::Deep(deep) = proposal.context else { return Err(InferenceError::Forbidden); };
        let plan = Box::pin(crate::app::services::external_mcp::deep::Plan::prepare(
            db, encryption, proposal.agent_id, *op, args,
        )).await?;
        if deep.requester_user_id != owner.user_id || !plan.ask || scope != plan.scope || *expected != plan.stamp {
            return Err(InferenceError::Forbidden);
        }
        configuration::AgentConfiguration {
            label: args["service_code"].as_str().ok_or(InferenceError::Forbidden)?.to_owned(),
            tool: json!({"operation":op.name(),"account":hex::encode(expected)}),
            params: Default::default(),
        }
    } else if let DirectoryApprovalInput::Console(op, args, expected) = &proposal.arguments {
        match proposal.context {
            ApprovalContext::Work { work_id, requester_user_id, .. } if requester_user_id == owner.user_id => {
                if crate::app::work::skill_admission::authorized(db, proposal.agent_id, work_id).await?.is_some() {
                    return Err(InferenceError::Forbidden);
                }
            }
            ApprovalContext::Deep(deep) if deep.requester_user_id == owner.user_id => {
                crate::app::services::native_capabilities::console::require_execution(
                    db, crate::app::conversation::inference::DeepDriver::ClaudeEmbedded.code(),
                ).await?;
            }
            _ => return Err(InferenceError::Forbidden),
        }
        crate::app::console::CommandRequest::parse(*op, args)?;
        let current = crate::app::services::native_capabilities::console::binding(db, proposal.agent_id).await?;
        if current != (scope.service_id, scope.connection_id, *expected) {
            return Err(InferenceError::Forbidden);
        }
        configuration::AgentConfiguration {
            label: "Console".into(),
            tool: json!({"code":"console","operation":op.tool().name,"account":hex::encode(expected)}),
            params: Default::default(),
        }
    } else if let DirectoryApprovalInput::Browser(tool, args, expected) = &proposal.arguments {
        let ApprovalContext::Work {work_id, run_id, requester_user_id, ..} = proposal.context else {
            return Err(InferenceError::Forbidden);
        };
        if requester_user_id != owner.user_id
            || crate::app::work::skill_admission::authorized(db, proposal.agent_id, work_id).await?.is_some()
        {
            return Err(InferenceError::Forbidden);
        }
        let mut plan = crate::app::browser::session::Plan::prepare(
            db, proposal.agent_id, work_id, run_id, scope.connection_id, tool.name,
            &crate::app::services::native_capabilities::browser::schema(tool.name), args.clone(),
        ).await?;
        if tool.name != "browser_open" {
            plan.require_observation(expected.ok_or(InferenceError::Forbidden)?);
        }
        let config = configuration::AgentConfiguration {
            label: "Browser".into(),
            tool: json!({"code":"browser","operation":tool.name,"plan":plan.signature()}),
            params: Default::default(),
        };
        browser_plan = Some(plan);
        config
    } else if let DirectoryApprovalInput::SearchWeb(args) = &proposal.arguments {
        let (plan, work) = match proposal.context {
            ApprovalContext::Work { work_id, requester_user_id, .. } if requester_user_id == owner.user_id =>
                (search::Plan::prepare(db, work_id, args).await?, Some(work_id)),
            ApprovalContext::Deep(deep) if deep.requester_user_id == owner.user_id =>
                (search::Plan::for_requester(db, owner.user_id, args).await?, None),
            _ => return Err(InferenceError::Forbidden),
        };
        let mut tool = json!({"code":"browser", "search":plan.snapshot()});
        // A Service generation Work may lose its original role while waiting
        // for approval or between the committed claim and the network call.
        if let Some(work_id) = work && let Some(target) = crate::app::work::skill_admission::authorized(
            db, proposal.agent_id, work_id,
        ).await? {
            tool["service_skill"] = Value::String(target);
        }
        search_plan = Some(Box::new(plan));
        configuration::AgentConfiguration {
            label: "Browser".into(),
            tool,
            params: Default::default(),
        }
    }else if let DirectoryApprovalInput::Service(change) = &proposal.arguments {
        let mut cfg = if change.op.service_code() == "file_sharing" {
            configuration::file_sharing(db, scope).await?
        } else {
            configuration::load_managed(db, scope, change.op.service_code()).await?
        };
        cfg.tool["delegation"] = change
            .snapshot(db, proposal.agent_id, scope, encryption)
            .await?;
        cfg
    } else if let DirectoryApprovalInput::Inspect(op, args) = &proposal.arguments {
        let (config, content) = inspection::snapshot(db, encryption, proposal, *op, args, &identity).await?;
        inspection_content = Some(content);
        config
    } else if let Some((path, args)) = proposal.service_skill() {
        let ApprovalContext::Work {work_id, ..} = proposal.context else {
            return Err(InferenceError::Forbidden);
        };
        let account = service_skill::validate(db, proposal.agent_id, work_id, args).await?;
        let mut cfg = configuration::file_sharing(db, scope).await?;
        cfg.tool["service_skill"] = json!({"path":path, "skills_connection":account});
        cfg
    } else if let DirectoryApprovalInput::CreateFile(args) = &proposal.arguments {
        let (_, requester) = proposal.context.file_origin()?;
        let mut cfg = configuration::file_sharing(db, scope).await?;
        if let Some((op, input)) = proposal.file_change() {
            let plan = Box::pin(crate::app::file_share::tools::Change::prepare(
                db, proposal.agent_id, requester, op, input, encryption,
            )).await?;
            cfg.tool["destination"] = plan.proof();
        } else {
            crate::app::file_share::creation::validate(db, proposal.agent_id, Some(requester), args).await?;
        }
        cfg
    } else {
        configuration::load(db, scope).await?
    };
    if let DirectoryApprovalInput::AgentAdmin(change) = &proposal.arguments {
        let (_, authority) = change.validate(db, proposal.agent_id, scope).await?;
        configuration.tool["delegation"] = authority;
        if proposal.read() == dispatch::ACTION {
            if !matches!(
                proposal.context,
                ApprovalContext::Principal { .. } | ApprovalContext::Work { .. }
            ) {
                return Err(InferenceError::Forbidden);
            }
            configuration.tool["portrait_model"] =
                dispatch::binding(db, encryption, proposal.agent_id).await?;
        }
    }
    let mut snapshot = Snapshot::new(
        encryption,
        proposal,
        identity,
        owner,
        mode,
        source,
        configuration,
    )?;
    snapshot.inspection_content = inspection_content;
    snapshot.browser_plan = browser_plan;
    snapshot.search_plan = search_plan;
    Ok(snapshot)
}

#[derive(FromRow)]
struct ActionRow {
    id: Uuid,
    mode: String,
    policy_source: String,
    status: String,
    decision_source: Option<String>,
    human_decided: bool,
    unexpired: bool,
    fingerprint: String,
    configuration_fingerprint: String,
    remember_configuration_fingerprint: Option<String>,
    encrypted_arguments: Option<String>,
    encrypted_receipt: Option<String>,
}

// Bind the observed destination to this request without changing the caller's
// arguments, operation key or subsequent receipt. Retries reuse the first seal.
fn open_arguments(
    key: &Encryption, proposal: &DirectoryApprovalProposal, id: Uuid, ciphertext: &str,
) -> Result<(String, Option<Value>), InferenceError> {
    let raw = key.decrypt(ciphertext).map_err(|_| InferenceError::Forbidden)?;
    if !proposal.overwrite_copy() {
        return Ok((raw, None));
    }
    let mut envelope: Value = serde_json::from_str(&raw).map_err(|_| InferenceError::Forbidden)?;
    if envelope["copy_request"] != json!(id) || !envelope["destination"].is_object() {
        return Err(InferenceError::Forbidden);
    }
    let arguments = envelope["arguments"].as_str().ok_or(InferenceError::Forbidden)?.to_owned();
    Ok((arguments, Some(envelope["destination"].take())))
}

impl ActionRow {
    fn authorized(&self) -> bool {
        self.human_decided
            && (self.decision_source.as_deref() == Some("human")
                || (self.decision_source.as_deref() == Some("policy")
                    && self.policy_source == "connection"
                    && self.mode == "enabled"))
    }

    fn request(
        &self,
        encryption: &Encryption,
        proposal: &DirectoryApprovalProposal,
        snapshot: &Snapshot,
    ) -> Result<ApprovalRequest, InferenceError> {
        if matches!(proposal.read(), Action::Change(_) | Action::Service(_))
            && (matches!(self.status.as_str(), "approved" | "pending")
                || generation::applies(proposal))
            && (snapshot.missing_reference
                || self.remember_configuration_fingerprint.as_deref()
                    != Some(&snapshot.remember_fingerprint))
        {
            return Err(InferenceError::Forbidden);
        }
        if self.fingerprint != snapshot.fingerprint
            || self.configuration_fingerprint != snapshot.configuration_fingerprint
            || self.mode != snapshot.mode()
            || self.policy_source != snapshot.policy_source
        {
            return Err(InferenceError::Forbidden);
        }
        let status = match self.status.as_str() {
            "pending" if self.unexpired && snapshot.mode == PolicyMode::Ask => {
                ApprovalStatus::Pending
            }
            "approved"
                if self.unexpired
                    && self.human_decided
                    && snapshot.mode != PolicyMode::Disabled =>
            {
                ApprovalStatus::Approved
            }
            "executing" if generation::applies(proposal) && self.human_decided => {
                // The run already exists. Only release its current public view.
                ApprovalStatus::Completed
            }
            "completed"
                if self.human_decided
                    && self.encrypted_receipt.is_some()
                    && snapshot.mode != PolicyMode::Disabled =>
            {
                ApprovalStatus::Completed
            }
            _ => ApprovalStatus::Closed,
        };
        if matches!(status, ApprovalStatus::Approved | ApprovalStatus::Completed)
            && !self.authorized()
        {
            return Err(InferenceError::Forbidden);
        }
        if matches!(status, ApprovalStatus::Pending | ApprovalStatus::Approved) {
            let ciphertext = self
                .encrypted_arguments
                .as_deref()
                .ok_or(InferenceError::Forbidden)?;
            if open_arguments(encryption, proposal, self.id, ciphertext)?.0
                != principal::sealed_arguments(proposal, &snapshot.arguments)?
            {
                return Err(InferenceError::Forbidden);
            }
        }
        snapshot.request(encryption, proposal, self.id, status)
    }
}

async fn locked_row(
    db: &mut Tx<'_>,
    proposal: &DirectoryApprovalProposal,
    snapshot: &Snapshot,
    request_id: Option<Uuid>,
) -> Result<Option<ActionRow>, InferenceError> {
    sqlx::query_as(
        "SELECT id, mode, policy_source, status, decision_source, decided_at IS NOT NULL AS human_decided,
                (expires_at IS NULL OR expires_at > clock_timestamp()) AS unexpired,
                fingerprint, configuration_fingerprint, remember_configuration_fingerprint,
                encrypted_arguments, encrypted_receipt
         FROM public.service_action_authorizations
         WHERE operation_key = $1 AND ($2::uuid IS NULL OR id = $2)
           AND agent_id = $3 AND approver_user_id = $4 AND policy_version = $5
           AND service_id = $6 AND connection_id = $7 AND context_key = $8
           AND source = 'mcp' AND runtime = 'internal' AND capability_kind = 'tool' AND capability_name = $9
           AND runtime_grant_id IS NULL AND runtime_grant_ref IS NULL AND runtime_permission_id IS NULL
           AND (CASE WHEN $10::boolean AND status IN ('executing','completed')
                     THEN dispatch_expected AND claimed_at IS NOT NULL
                          AND deferred_payload_fingerprint IS NOT NULL
                     ELSE NOT dispatch_expected END)
         FOR UPDATE",
    ).bind(&snapshot.operation_key).bind(request_id).bind(proposal.agent_id)
     .bind(snapshot.owner.user_id).bind(snapshot.owner.authorization_version)
     .bind(proposal.scope.service_id).bind(proposal.scope.connection_id).bind(&snapshot.context_key)
     .bind(proposal.read().name()).bind(generation::applies(proposal))
     .fetch_optional(&mut **db).await.map_err(storage)
}

#[derive(FromRow)]
pub(crate) struct PendingWorkAction {
    pub(crate) agent_id: i32,
    pub(crate) service_id: i32,
    pub(crate) connection_id: i32,
    pub(crate) capability_name: String,
    pub(crate) expires_at: Option<chrono::DateTime<chrono::Utc>>,
}

/// Inspect the request when its owner wakes. Return the deadline in this
/// same read and retire expired authority without changing a completed decision.
pub(crate) async fn pending_work_action(
    db: &mut Tx<'_>,
    request_id: Uuid,
) -> Result<Option<PendingWorkAction>, InferenceError> {
    sqlx::query_as(
        "WITH expired AS (
        UPDATE public.service_action_authorizations
        SET status='expired',encrypted_arguments=NULL,notification_due_at=NULL,
            wake_due_at=statement_timestamp(),finished_at=statement_timestamp()
        WHERE id=$1 AND context_key LIKE 'work:%' AND source='mcp' AND runtime='internal'
          AND capability_kind='tool' AND mode='ask' AND status IN ('pending','approved')
          AND expires_at<=clock_timestamp() RETURNING id)
         SELECT r.agent_id,r.service_id,r.connection_id,r.capability_name,r.expires_at
         FROM public.service_action_authorizations r
         JOIN public.agents a ON r.agent_id=a.id AND a.deleted_at IS NULL
            AND a.authorization_version=r.policy_version AND a.user_id=r.approver_user_id
         WHERE r.id=$1 AND r.context_key LIKE 'work:%' AND r.runtime='internal' AND r.source='mcp'
           AND r.mode='ask' AND r.status='pending' AND (r.expires_at IS NULL OR r.expires_at>clock_timestamp())
           AND r.service_id IS NOT NULL AND r.connection_id IS NOT NULL
           AND NOT EXISTS(SELECT FROM expired)",
    )
    .bind(request_id)
    .fetch_optional(&mut **db)
    .await
    .map_err(storage)
}

/// Insert one pending request and schedule the canonical notification outbox.
/// The caller commits it alongside the matching suspended checkpoint.
/// Observe a live SDK wait without upgrading shared agent locks while a
/// reviewer is deciding. This hint never authorizes execution.
pub(crate) async fn deep_pending(
    tx: &mut Tx<'_>, request: Uuid, session: Uuid, submission: Uuid,
) -> Result<bool, InferenceError> {
    sqlx::query_scalar("SELECT EXISTS (
        SELECT FROM service_action_authorizations WHERE id=$1 AND context_key=$2
        AND status='pending' AND (expires_at IS NULL OR expires_at>clock_timestamp()))")
        .bind(request).bind(format!("deep:{session}:submission:{submission}"))
        .fetch_one(&mut **tx).await.map_err(storage)
}

pub(crate) async fn reserve(
    db: &mut Tx<'_>,
    encryption: &Encryption,
    proposal: &DirectoryApprovalProposal,
) -> Result<ApprovalRequest, InferenceError> {
    let snapshot = snapshot(db, encryption, proposal).await?;
    reserve_snapshot(db, encryption, proposal, snapshot).await
}

/// Only a failed preflight can become a local rejection. Once reservation
/// starts, all errors (including a conflicting existing decision) propagate.
pub(crate) async fn reserve_work_service(
    db: &mut Tx<'_>,
    encryption: &Encryption,
    proposal: &DirectoryApprovalProposal,
) -> Result<Option<ApprovalRequest>, InferenceError> {
    use sqlx::Acquire;
    if !(matches!(proposal.context, ApprovalContext::Work { .. })
        || matches!(proposal.context, ApprovalContext::Deep(_)) && matches!(proposal.arguments, DirectoryApprovalInput::Service(_)))
        || !(matches!(proposal.arguments, DirectoryApprovalInput::Service(_))
            || matches!(proposal.read(), Action::Change(op) if op.account()))
    {
        return Err(InferenceError::Forbidden);
    }
    let mut probe = db.begin().await.map_err(storage)?;
    let checked = match Box::pin(snapshot(&mut probe, encryption, proposal)).await {
        Ok(checked) => checked,
        Err(InferenceError::InvalidRequest(_) | InferenceError::Forbidden) => {
            probe.rollback().await.map_err(storage)?;
            return Ok(None);
        }
        Err(error) => return Err(error),
    };
    // Some domains encode a missing or inaccessible target as an ineligible
    // pre-image. Never turn a conflicting existing decision into a new denial.
    if checked.missing_reference && locked_row(&mut probe, proposal, &checked, None).await?.is_none() {
        probe.rollback().await.map_err(storage)?;
        return Ok(None);
    }
    probe.commit().await.map_err(storage)?;
    reserve_snapshot(db, encryption, proposal, checked).await.map(Some)
}

async fn reserve_snapshot(
    db: &mut Tx<'_>,
    encryption: &Encryption,
    proposal: &DirectoryApprovalProposal,
    snapshot: Snapshot,
) -> Result<ApprovalRequest, InferenceError> {
    if let Some(row) = locked_row(db, proposal, &snapshot, None).await? {
        return row.request(encryption, proposal, &snapshot);
    }
    // These actions have a single dispatcher, including when a manager has
    // enabled the function locally. Still issue one sealed permit per operation.
    let automatic = snapshot.mode == PolicyMode::Enabled
        && snapshot.policy_source == "connection"
        && (proposal.file_change().is_some() || matches!(
            proposal.read(),
            Action::Service(_) | Action::Change(_) | Action::SetHarness | Action::ResetHarness
        ));
    if snapshot.missing_reference || (snapshot.mode != PolicyMode::Ask && !automatic) {
        return Err(InferenceError::Forbidden);
    }
    let refused = sqlx::query_scalar::<_, Uuid>(
        "SELECT id FROM public.service_action_authorizations
         WHERE agent_id = $1 AND context_key = $2 AND source = 'mcp' AND runtime = 'internal'
           AND capability_kind = 'tool' AND capability_name = $8 AND connection_id = $3
           AND fingerprint = $4 AND policy_version = $6 AND approver_user_id=$10
           AND (configuration_fingerprint=$5 OR
                (context_key LIKE 'work:%' AND remember_configuration_fingerprint=$9))
           AND mode = 'ask' AND policy_source = $7 AND status = 'denied'
           AND created_at > clock_timestamp() - interval '24 hours'
         ORDER BY created_at DESC LIMIT 1",
    )
    .bind(proposal.agent_id)
    .bind(&snapshot.context_key)
    .bind(proposal.scope.connection_id)
    .bind(&snapshot.fingerprint)
    .bind(&snapshot.configuration_fingerprint)
    .bind(snapshot.owner.authorization_version)
    .bind(snapshot.policy_source)
    .bind(proposal.read().name())
    .bind(&snapshot.remember_fingerprint)
    .bind(snapshot.owner.user_id)
    .fetch_optional(&mut **db)
    .await
    .map_err(storage)?;
    if let Some(id) = refused {
        return Ok(ApprovalRequest {
            id,
            status: ApprovalStatus::Closed,
            proof: None,
        });
    }
    let (agent_open, owner_open): (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM public.service_action_authorizations WHERE agent_id = $1 AND status = ANY($3)),
                (SELECT count(*) FROM public.service_action_authorizations WHERE approver_user_id = $2 AND status = ANY($3))",
    ).bind(proposal.agent_id).bind(snapshot.owner.user_id).bind(OPEN)
     .fetch_one(&mut **db).await.map_err(storage)?;
    if agent_open >= 50 || owner_open >= 200 {
        return Err(InferenceError::BudgetExhausted);
    }
    let id = Uuid::new_v4();
    let mut sealed = principal::sealed_arguments(proposal, &snapshot.arguments)?;
    if proposal.overwrite_copy() {
        let DirectoryApprovalInput::Service(request) = &proposal.arguments else {
            return Err(InferenceError::Forbidden);
        };
        let observed = request.copy_observation.as_ref().ok_or(InferenceError::Forbidden)?;
        let (op, args) = proposal.file_change().ok_or(InferenceError::Forbidden)?;
        let (_, requester) = proposal.context.file_origin()?;
        let mut plan = Box::pin(crate::app::file_share::tools::Change::prepare(
            db, proposal.agent_id, requester, op, args, encryption,
        )).await?;
        plan.bind_copy(observed.clone())?;
        sealed = canonical(&json!({"copy_request":id, "arguments":sealed, "destination":observed}))?;
    }
    let name = proposal.read().name();
    let preview = format!(
        "{}: {name}\nmcp/tool: {name}\n{}\n{{}}",
        snapshot.label, snapshot.policy_source
    );
    let inserted = sqlx::query_scalar::<_, Uuid>(
        "INSERT INTO public.service_action_authorizations (
            id, operation_key, agent_id, approver_user_id, service_id, connection_id, source,
            capability_kind, capability_name, runtime, context_key, fingerprint, configuration_fingerprint,
            remember_configuration_fingerprint, policy_source, mode, status, policy_version,
            preview, encrypted_arguments, notification_due_at, decision_source, decided_at
         ) VALUES ($1,$2,$3,$4,$5,$6,'mcp','tool',$15,'internal',$7,$8,$9,$10,$11,
            CASE WHEN $16 THEN 'enabled' ELSE 'ask' END,
            CASE WHEN $16 THEN 'approved' ELSE 'pending' END,$12,$13,$14,
            CASE WHEN NOT $16 THEN clock_timestamp() END,
            CASE WHEN $16 THEN 'policy' END,CASE WHEN $16 THEN clock_timestamp() END)
         ON CONFLICT (operation_key) DO NOTHING RETURNING id",
    ).bind(id).bind(&snapshot.operation_key).bind(proposal.agent_id).bind(snapshot.owner.user_id)
     .bind(proposal.scope.service_id).bind(proposal.scope.connection_id).bind(&snapshot.context_key)
     .bind(&snapshot.fingerprint).bind(&snapshot.configuration_fingerprint).bind(&snapshot.remember_fingerprint)
     .bind(snapshot.policy_source).bind(snapshot.owner.authorization_version).bind(preview)
     .bind(encryption.encrypt(&sealed)).bind(name).bind(automatic).fetch_optional(&mut **db).await.map_err(storage)?;
    if inserted != Some(id) {
        return Err(InferenceError::Forbidden);
    }
    if automatic {
        return snapshot.request(encryption, proposal, id, ApprovalStatus::Approved);
    }
    notifications::requested(db).await.map_err(storage)?;
    if let DirectoryApprovalInput::Mail(mail)=&proposal.arguments{
        mail.attach(db,id).await?;
    }
    if let ApprovalContext::Work {work_id,requester_user_id,..}=proposal.context
        && requester_user_id==snapshot.owner.user_id
        && matches!(proposal.arguments,DirectoryApprovalInput::List(_)|DirectoryApprovalInput::Members(_)|DirectoryApprovalInput::Agents(_))
        && snapshot.arguments.len()<=256
        && snapshot.arguments.bytes().all(|c| c.is_ascii_alphanumeric() || b"{}[]\":,_ -".contains(&c)) {
        let detail=format!("Work {work_id}\n{name} {}",snapshot.arguments);
        let room = crate::app::work::execution::approval_room(
            db,
            work_id,
            proposal.agent_id,
            requester_user_id,
        )
        .await?;
        Box::pin(crate::app::messenger::choices::notify(
            db,
            proposal.agent_id,
            requester_user_id,
            id,
            &detail,
            room,
        ))
        .await?;
    }
    snapshot.request(encryption, proposal, id, ApprovalStatus::Pending)
}

pub(crate) async fn inspect(
    db: &mut Tx<'_>,
    encryption: &Encryption,
    proposal: &DirectoryApprovalProposal,
    request_id: Uuid,
) -> Result<ApprovalRequest, InferenceError> {
    let snapshot = snapshot(db, encryption, proposal).await?;
    let row = locked_row(db, proposal, &snapshot, Some(request_id))
        .await?
        .ok_or(InferenceError::Forbidden)?;
    row.request(encryption, proposal, &snapshot)
}

/// Stop the exact parked operation even if its owner or configuration changed.
/// Only Conversation can supply the proposal recovered from its sealed wait.
pub(crate) async fn invalidate(
    db: &mut Tx<'_>,
    encryption: &Encryption,
    proposal: &DirectoryApprovalProposal,
    request_id: Uuid,
) -> Result<bool, InferenceError> {
    let identity = proposal.identity(encryption)?;
    let matching = sqlx::query_as::<_, (String, bool)>(
        "SELECT status, (operation_key = $2 AND agent_id = $3 AND context_key = $4 AND fingerprint = $5
           AND (service_id = $6 OR service_id IS NULL) AND (connection_id = $7 OR connection_id IS NULL)
           AND source = 'mcp' AND runtime = 'internal' AND capability_kind = 'tool' AND capability_name = $8
           AND runtime_grant_id IS NULL AND runtime_grant_ref IS NULL AND runtime_permission_id IS NULL
           AND NOT dispatch_expected) AS exact
         FROM public.service_action_authorizations WHERE id = $1 FOR UPDATE",
    ).bind(request_id).bind(identity.operation_key).bind(proposal.agent_id).bind(identity.context_key)
     .bind(fingerprint_bytes(encryption, &identity.arguments))
     .bind(proposal.scope.service_id).bind(proposal.scope.connection_id)
     .bind(proposal.read().name())
     .fetch_optional(&mut **db).await.map_err(storage)?;
    match matching
        .as_ref()
        .map(|(status, exact)| (status.as_str(), *exact))
    {
        None | Some(("denied" | "expired" | "invalidated", true)) => return Ok(false),
        Some(("pending" | "approved", true)) => {}
        _ => return Err(InferenceError::Forbidden),
    }
    sqlx::query(
        "UPDATE public.service_action_authorizations
         SET status = 'invalidated', encrypted_arguments = NULL, notification_due_at = NULL,
             finished_at = clock_timestamp(), wake_due_at = clock_timestamp() WHERE id = $1",
    )
    .bind(request_id)
    .execute(&mut **db)
    .await
    .map_err(storage)?;
    notifications::changed(db).await.map_err(storage)?;
    Ok(true)
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct DirectoryReceipt {
    request_id: Uuid,
    operation_id: Uuid,
    operation_key: String,
    arguments_fingerprint: String,
    configuration_fingerprint: String,
    content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    members_v1: Option<MembersOutcome>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    account_after: Option<String>,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum MembersOutcome {
    Page,
    TeamNotFound,
}

impl DirectoryReceipt {
    fn matches(
        &self,
        request_id: Uuid,
        operation_id: Uuid,
        operation_key: &str,
        arguments_fingerprint: &str,
        configuration_fingerprint: &str,
    ) -> bool {
        self.request_id == request_id
            && self.operation_id == operation_id
            && self.operation_key == operation_key
            && self.arguments_fingerprint == arguments_fingerprint
            && self.configuration_fingerprint == configuration_fingerprint
    }

    fn outcome(self, read: Action) -> Result<ApprovalOutcome, InferenceError> {
        match (read, self.members_v1) {
            (
                Action::List
                | Action::Connected(_)
                | Action::Console(_)
                | Action::Browser(_)
                | Action::SearchWeb
                | Action::Agents
                | Action::Service(_)
                | Action::Change(_)
                | Action::SetHarness
                | Action::ResetHarness
                | Action::Inspect(_)
                | Action::MailProcess | Action::MailChange(_)
                | Action::CreateFile,
                None,
            )
            | (Action::Members, Some(MembersOutcome::Page)) => {
                Ok(ApprovalOutcome::Completed(self.content))
            }
            (Action::Members, Some(MembersOutcome::TeamNotFound))
                if self.content == DirectoryReadOutcome::TeamNotFound.content() =>
            {
                Ok(ApprovalOutcome::CompletedMissing)
            }
            _ => Err(InferenceError::Forbidden),
        }
    }
}

/// A local assignment and its encrypted receipt must commit together, even
/// when the authorization expires while waiting for the target lock.
pub(crate) async fn complete(
    db: &mut Tx<'_>,
    encryption: &Encryption,
    proposal: &DirectoryApprovalProposal,
    request_id: Uuid,
) -> Result<ApprovalOutcome, InferenceError> {
    use sqlx::Acquire;
    if generation::applies(proposal) {
        return Err(InferenceError::Forbidden);
    }
    if !proposal.read().mutation() {
        return complete_locked(db, encryption, proposal, request_id, Purpose::Execute).await;
    }
    let mut effect = db.begin().await.map_err(storage)?;
    let result = complete_locked(&mut effect, encryption, proposal, request_id, Purpose::Execute).await;
    if matches!(&result, Ok(ApprovalOutcome::Completed(_))) {
        effect.commit().await.map_err(storage)?;
    } else {
        effect.rollback().await.map_err(storage)?;
    }
    result
}

async fn complete_locked(
    db: &mut Tx<'_>,
    encryption: &Encryption,
    proposal: &DirectoryApprovalProposal,
    request_id: Uuid,
    purpose: Purpose,
) -> Result<ApprovalOutcome, InferenceError> {
    let snapshot = snapshot_for(db, encryption, proposal, purpose).await?;
    let row = locked_row(db, proposal, &snapshot, Some(request_id))
        .await?
        .ok_or(InferenceError::Forbidden)?;
    let state = row.request(encryption, proposal, &snapshot)?.status;
    if purpose == Purpose::VerifyReceipt && state != ApprovalStatus::Completed {
        return Err(InferenceError::Forbidden);
    }
    match state {
        ApprovalStatus::Pending => return Ok(ApprovalOutcome::Pending),
        ApprovalStatus::Closed => return Ok(ApprovalOutcome::Closed),
        ApprovalStatus::Approved | ApprovalStatus::Completed => {}
    }
    if !authorize::lock_any(db, snapshot.owner.user_id, None, &["PERMISSION_DECIDE"])
        .await
        .map_err(storage)?
    {
        return Err(InferenceError::Forbidden);
    }
    if state == ApprovalStatus::Approved && proposal.dispatch() {
        return Err(InferenceError::Forbidden);
    }
    if state == ApprovalStatus::Completed {
        let ciphertext = row
            .encrypted_receipt
            .as_deref()
            .ok_or(InferenceError::Forbidden)?;
        let raw = encryption
            .decrypt(ciphertext)
            .map_err(|_| InferenceError::Forbidden)?;
        let receipt: DirectoryReceipt =
            serde_json::from_str(&raw).map_err(|_| InferenceError::Forbidden)?;
        if !receipt.matches(
            request_id,
            proposal.operation_id,
            &snapshot.operation_key,
            &snapshot.fingerprint,
            &snapshot.configuration_fingerprint,
        ) {
            return Err(InferenceError::Forbidden);
        }
        if let DirectoryApprovalInput::Service(change) = &proposal.arguments {
            let current = change
                .snapshot(db, proposal.agent_id, proposal.scope, encryption)
                .await?;
            #[cfg(target_os="linux")]
            let current=if change.op==crate::app::services::native_capabilities::ServiceChange::GenerateImage{
                Box::pin(crate::app::image::generation::delegated::after(db,proposal.agent_id,request_id,current)).await?
            }else{current};
            let expected = receipt.account_after.as_deref().ok_or(InferenceError::Forbidden)?;
            // Older receipts carry the entire post-write snapshot. Accept
            // those only under their original exact fingerprint.
            if fingerprint(encryption, &current)? != expected {
                let mut scope = current;
                change.receipt_scope(db, &mut scope).await?;
                if fingerprint(encryption, &scope)? != expected {
                    return Err(InferenceError::Forbidden);
                }
            }
            #[cfg(target_os="linux")]
            if change.op==crate::app::services::native_capabilities::ServiceChange::PdfPage{
                Box::pin(crate::app::image::pdf::approval::verify(db,proposal.agent_id,change.work,&change.args,&receipt.content)).await?;
            }
        }
        if let DirectoryApprovalInput::AgentAdmin(change) = &proposal.arguments {
            let (permit, current) = change
                .validate(db, proposal.agent_id, proposal.scope)
                .await?;
            let result =
                serde_json::from_str(&receipt.content).map_err(|_| InferenceError::Forbidden)?;
            if change.action == dispatch::ACTION
                || matches!(change.action,Action::Change(op) if op.account())
            {
                if receipt.account_after.as_deref()
                    != Some(fingerprint(encryption, &current)?.as_str())
                {
                    return Err(InferenceError::Forbidden);
                }
            } else if matches!(change.action, Action::Change(_)) {
                permit
                    .verify_reference(db, &change.arguments, &result)
                    .await?;
            } else {
                permit
                    .verify_change(
                        db,
                        change.target.ok_or(InferenceError::Forbidden)?,
                        &result,
                        true,
                    )
                    .await?;
            }
        }
        if let Some((path,args)) = proposal.service_skill() {
            service_skill::verify(db, proposal.agent_id, args, path, &Value::String(receipt.content.clone())).await?;
        } else if proposal.read() == Action::CreateFile && proposal.file_change().is_none() {
            let content: Value =
                serde_json::from_str(&receipt.content).map_err(|_| InferenceError::Forbidden)?;
            let uri=content["uri"].as_str().ok_or(InferenceError::Forbidden)?;
            let DirectoryApprovalInput::CreateFile(args) = &proposal.arguments else {
                return Err(InferenceError::Forbidden);
            };
            let (origin, requester) = proposal.context.file_origin()?;
            crate::app::file_share::creation::verify(db, proposal.agent_id, Some(requester),
                origin, proposal.operation_id, args, uri).await?;
        }
        return receipt.outcome(proposal.read());
    }

    let binding = Binding {
        service_id: proposal.scope.service_id,
        connection_id: proposal.scope.connection_id,
    };
    let read = proposal.read();
    let outcome = if let DirectoryApprovalInput::Mail(mail)=&proposal.arguments{
        DirectoryReadOutcome::Page(mail.apply(db,Some(request_id),true).await?.to_string())
    }else if let Some(content) = snapshot.inspection_content.as_ref() {
        DirectoryReadOutcome::Page(content.clone())
    } else if let DirectoryApprovalInput::CreateFile(args) = &proposal.arguments {
        let (origin, requester) = proposal.context.file_origin()?;
        let content = crate::app::mcp::native::create_file(
            db, proposal.agent_id, Some(requester), origin, proposal.operation_id, args.clone(),
        ).await?;
        DirectoryReadOutcome::Page(content)
    } else if let DirectoryApprovalInput::Service(change) = &proposal.arguments {
        let data = change
            .apply(
                db,
                proposal.agent_id,
                proposal.scope,
                encryption,
                match proposal.context {
                    ApprovalContext::Work { work_id, .. } => Some(work_id),
                    _ => None,
                },
            )
            .await?;
        if let ApprovalContext::Work{work_id,..}=proposal.context
            && let crate::app::services::native_capabilities::ServiceChange::File(op)=change.op {
            let uri=data["uri"].as_str().ok_or(InferenceError::Storage)?;
            let (title,revision)=crate::app::document::file_change::artifact(db,proposal.agent_id,work_id,uri).await?;
            crate::app::work::inference::tool_effects::record_file(db,work_id,proposal.operation_id,uri,&title,op.tool().name,revision).await?;
        }
        DirectoryReadOutcome::Page(data.to_string())
    } else if let DirectoryApprovalInput::AgentAdmin(change) = &proposal.arguments {
        let (permit, _) = change
            .validate(db, proposal.agent_id, proposal.scope)
            .await?;
        let args = change
            .arguments
            .as_object()
            .ok_or(InferenceError::Forbidden)?
            .clone();
        let value = permit.call(db, args, Some(encryption)).await?;
        DirectoryReadOutcome::Page(value.to_string())
    } else {
        proposal.arguments.execute(db, binding).await?
    };
    let members_v1 = match (read, &outcome) {
        (
            Action::List
            | Action::Connected(_)
            | Action::Console(_)
            | Action::Browser(_)
            | Action::SearchWeb
            | Action::Agents
            | Action::Service(_)
            | Action::Change(_)
            | Action::SetHarness
            | Action::ResetHarness
            | Action::Inspect(_)
            | Action::MailProcess | Action::MailChange(_)
            | Action::CreateFile,
            _,
        ) => None,
        (Action::Members, DirectoryReadOutcome::Page(_)) => Some(MembersOutcome::Page),
        (Action::Members, DirectoryReadOutcome::TeamNotFound) => Some(MembersOutcome::TeamNotFound),
    };
    // An Account receipt must remain tied to the same resolved account,
    // settings and function states, even if the public view is identical.
    let account_after = if let DirectoryApprovalInput::Service(change) = &proposal.arguments {
        let mut current = change
            .snapshot(db, proposal.agent_id, proposal.scope, encryption)
            .await?;
        change.receipt_scope(db, &mut current).await?;
        Some(fingerprint(encryption, &current)?)
    } else if let DirectoryApprovalInput::AgentAdmin(change) = &proposal.arguments
        && matches!(change.action,Action::Change(op) if op.account())
    {
        let (_, after) = change
            .validate(db, proposal.agent_id, proposal.scope)
            .await?;
        Some(fingerprint(encryption, &after)?)
    } else {
        None
    };
    let receipt = DirectoryReceipt {
        account_after,
        request_id,
        operation_id: proposal.operation_id,
        operation_key: snapshot.operation_key,
        arguments_fingerprint: snapshot.fingerprint,
        configuration_fingerprint: snapshot.configuration_fingerprint,
        content: outcome.content().to_owned(),
        members_v1,
    };
    let ciphertext =
        encryption.encrypt(&serde_json::to_string(&receipt).map_err(|_| InferenceError::Storage)?);
    let finalized = sqlx::query_scalar::<_, Uuid>(
        "UPDATE public.service_action_authorizations
         SET status = 'completed', claimed_at = clock_timestamp(), finished_at = clock_timestamp(),
             encrypted_arguments = NULL, encrypted_receipt = $2, notification_due_at = NULL
         WHERE id = $1 AND status = 'approved'
           AND (decision_source='human' OR (decision_source='policy' AND mode='enabled' AND policy_source='connection'))
           AND (expires_at IS NULL OR expires_at > clock_timestamp()) RETURNING id",
    )
    .bind(request_id)
    .bind(ciphertext)
    .fetch_optional(&mut **db)
    .await
    .map_err(storage)?;
    if finalized != Some(request_id) {
        return Ok(ApprovalOutcome::Closed);
    }
    receipt.outcome(read)
}

fn canonical(value: &Value) -> Result<String, InferenceError> {
    let mut sorted = value.clone();
    sorted.sort_all_objects();
    serde_json::to_string(&sorted).map_err(|_| InferenceError::Storage)
}

fn fingerprint(encryption: &Encryption, value: &Value) -> Result<String, InferenceError> {
    Ok(fingerprint_bytes(encryption, &canonical(value)?))
}

fn fingerprint_bytes(encryption: &Encryption, canonical: &str) -> String {
    hex::encode(encryption.authenticate(FINGERPRINT_DOMAIN, canonical.as_bytes()))
}

fn storage(_: sqlx::Error) -> InferenceError {
    InferenceError::Storage
}

/// The ledger can restore a past result even after deletion. Before giving
/// that result to a model, reauthorize its original resources.
pub(crate) async fn verify_completed(
    db: &mut Tx<'_>,
    encryption: &Encryption,
    proposal: &DirectoryApprovalProposal,
    request_id: Uuid,
    result: &Value,
) -> Result<(), InferenceError> {
    if generation::applies(proposal) {
        return Err(InferenceError::Forbidden);
    }
    let receipt = match complete_locked(db, encryption, proposal, request_id, Purpose::VerifyReceipt).await? {
        ApprovalOutcome::Completed(content) => DirectoryReadOutcome::Page(content),
        ApprovalOutcome::CompletedMissing => DirectoryReadOutcome::TeamNotFound,
        _ => return Err(InferenceError::Forbidden),
    };
    if result.as_str() != Some(receipt.content()) {
        return Err(InferenceError::Forbidden);
    }
    proposal.authorize_directory_receipt(db, receipt.content()).await
}

impl DirectoryApprovalProposal {
    pub(crate) async fn authorize_directory_receipt(
        &self, db: &mut Tx<'_>, content: &str,
    ) -> Result<(), InferenceError> {
        if let Ok(read) = self.read().directory() {
            let input = self.arguments.value()?;
            let args = input.as_object().ok_or(InferenceError::Forbidden)?;
            if !read.receipt_visible(db, args, content).await? {
                return Err(InferenceError::Forbidden);
            }
        }
        Ok(())
    }
}
