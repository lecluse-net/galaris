//! Durable, single-use human approval for native team directory reads.
//!
//! The caller owns the transaction, the authenticated Deep context and lease,
//! and the matching Conversation checkpoint. The human decision and the
//! subsequent consumption are independent transitions in that scope.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{FromRow, Postgres, Transaction};
use uuid::Uuid;

use crate::{
    app::agent::contracts::InferenceError,
    core::{authorize, params::crypto::Encryption},
};

use super::{
    Binding, DirectoryRead, DirectoryReadOutcome, PolicyMode, PolicyScope, PolicySource, TeamList,
    lock_internal_execute, lock_policy_for,
    members::{self, TeamMembers},
};

mod answer;
mod configuration;
mod history;
mod inactive;
mod remember;
#[cfg(test)]
mod tests;

pub(crate) use answer::answer;
#[cfg(test)]
use answer::answer_once;
pub(crate) use history::{HumanDecision, matches_human_history};
pub(crate) use inactive::{
    InactiveStatus, can_cancel, cancel_unconsumed, cancelled_history, inactive_status,
};
pub(crate) use remember::{can_remember, lock_remember_service, revoke_stale_remembered};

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

#[derive(Clone)]
pub(crate) struct DirectoryApprovalProposal {
    pub(crate) agent_id: i32,
    pub(crate) operation_id: Uuid,
    pub(crate) context: DeepContext,
    pub(crate) scope: PolicyScope,
    pub(crate) arguments: DirectoryApprovalInput,
}

#[derive(Clone)]
pub(crate) enum DirectoryApprovalInput {
    List(TeamList),
    Members(TeamMembers),
}

impl DirectoryApprovalInput {
    fn value(&self) -> Result<Value, InferenceError> {
        match self {
            Self::List(arguments) => {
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

    async fn execute(
        &self,
        db: &mut Tx<'_>,
        binding: Binding,
    ) -> Result<DirectoryReadOutcome, InferenceError> {
        match self {
            Self::List(arguments) => binding
                .list(db, arguments.clone())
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
        let context = proposal.context;
        let data = canonical(&json!({
            "request_id": request_id, "agent_id": proposal.agent_id, "operation_id": proposal.operation_id,
            "approver_user_id": owner.user_id, "policy_version": owner.authorization_version,
            "service_id": proposal.scope.service_id, "connection_id": proposal.scope.connection_id,
            "session_id": context.session_id, "submission_id": context.submission_id,
            "room_id": context.room_id, "requester_user_id": context.requester_user_id,
            "arguments": proposal.arguments.value()?, "configuration_fingerprint": configuration_fingerprint,
        }))?;
        let domain: &[u8] = match proposal.read() {
            DirectoryRead::List => b"galaris-team-list-approval-proof/v1:",
            DirectoryRead::Members => b"galaris-team-members-approval-proof/v1:",
            DirectoryRead::Agents => return Err(InferenceError::Forbidden),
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

#[derive(FromRow)]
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
    let owner = sqlx::query_as::<_, Owner>(
        "SELECT user_id, authorization_version FROM public.agents
         WHERE id = $1 AND deleted_at IS NULL FOR NO KEY UPDATE",
    )
    .bind(agent_id)
    .fetch_optional(&mut **db)
    .await
    .map_err(storage)?
    .ok_or(InferenceError::Forbidden)?;
    // Rust writers sharing an approver serialize the per-user pending quota.
    // The row lock below still conflicts with Python's FOR UPDATE, while a
    // native Chat reader that already holds User SHARE can finish its read.
    sqlx::query(
        "SELECT pg_advisory_xact_lock(hashtextextended('galaris-service-approval-owner:' || $1::integer::text, 0))",
    )
    .bind(owner.user_id)
    .execute(&mut **db)
    .await
    .map_err(storage)?;
    let active = sqlx::query_scalar::<_, i32>(
        "SELECT id FROM public.users WHERE id = $1 AND is_active FOR SHARE",
    )
    .bind(owner.user_id)
    .fetch_optional(&mut **db)
    .await
    .map_err(storage)?;
    if active.is_none() {
        return Err(InferenceError::Forbidden);
    }
    Ok(owner)
}

struct Snapshot {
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
    pub(crate) fn read(&self) -> DirectoryRead {
        match self.arguments {
            DirectoryApprovalInput::List(_) => DirectoryRead::List,
            DirectoryApprovalInput::Members(_) => DirectoryRead::Members,
        }
    }

    fn identity(&self, encryption: &Encryption) -> Result<Identity, InferenceError> {
        let context = self.context;
        if self.agent_id <= 0
            || context.requester_user_id <= 0
            || self.operation_id.is_nil()
            || self.scope.connection_id <= 0
            || self.scope.service_id <= 0
            || [context.session_id, context.submission_id, context.room_id]
                .iter()
                .any(Uuid::is_nil)
        {
            return Err(InferenceError::Forbidden);
        }
        let context_key = format!(
            "deep:{}:submission:{}",
            context.session_id, context.submission_id
        );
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
        let context_snapshot = json!({
            "room": context.room_id, "workspace": "", "requester": context.requester_user_id,
            "submission": context.submission_id,
        });
        let reason = match proposal.read() {
            DirectoryRead::List => {
                "Read the shared team directory without granting access or changing memberships"
            }
            DirectoryRead::Members => {
                "Read current team memberships without granting access or changing them"
            }
            DirectoryRead::Agents => return Err(InferenceError::Forbidden),
        };
        let snapshot = json!({
            "tool": configuration.tool, "params": configuration.params, "classification": "enabled",
            "reason": reason,
        });
        let mut reminder = snapshot.clone();
        reminder["context"] = context_snapshot.clone();
        let mut configuration_snapshot = snapshot;
        configuration_snapshot["context_snapshot"] = context_snapshot;
        configuration_snapshot["runtime_grant"] = Value::Null;
        Ok(Self {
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

async fn snapshot(
    db: &mut Tx<'_>,
    encryption: &Encryption,
    proposal: &DirectoryApprovalProposal,
) -> Result<Snapshot, InferenceError> {
    let identity = proposal.identity(encryption)?;
    let owner = lock_owner(db, proposal.agent_id).await?;
    lock_internal_execute(db).await?;
    let (scope, mode, source) = lock_policy_for(db, proposal.agent_id, proposal.read()).await?;
    if scope != proposal.scope {
        return Err(InferenceError::Forbidden);
    }
    let configuration = configuration::load(db, scope).await?;
    Snapshot::new(
        encryption,
        proposal,
        identity,
        owner,
        mode,
        source,
        configuration,
    )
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

impl ActionRow {
    fn request(
        &self,
        encryption: &Encryption,
        proposal: &DirectoryApprovalProposal,
        snapshot: &Snapshot,
    ) -> Result<ApprovalRequest, InferenceError> {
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
            && self.decision_source.as_deref() != Some("human")
        {
            return Err(InferenceError::Forbidden);
        }
        if matches!(status, ApprovalStatus::Pending | ApprovalStatus::Approved) {
            let ciphertext = self
                .encrypted_arguments
                .as_deref()
                .ok_or(InferenceError::Forbidden)?;
            if encryption
                .decrypt(ciphertext)
                .map_err(|_| InferenceError::Forbidden)?
                != snapshot.arguments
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
           AND NOT dispatch_expected
         FOR UPDATE",
    ).bind(&snapshot.operation_key).bind(request_id).bind(proposal.agent_id)
     .bind(snapshot.owner.user_id).bind(snapshot.owner.authorization_version)
     .bind(proposal.scope.service_id).bind(proposal.scope.connection_id).bind(&snapshot.context_key)
     .bind(proposal.read().name())
     .fetch_optional(&mut **db).await.map_err(storage)
}

/// Insert one pending request and schedule the canonical notification outbox.
/// The caller commits this alongside the matching suspended Deep checkpoint.
pub(crate) async fn reserve(
    db: &mut Tx<'_>,
    encryption: &Encryption,
    proposal: &DirectoryApprovalProposal,
) -> Result<ApprovalRequest, InferenceError> {
    let snapshot = snapshot(db, encryption, proposal).await?;
    if let Some(row) = locked_row(db, proposal, &snapshot, None).await? {
        return row.request(encryption, proposal, &snapshot);
    }
    if snapshot.mode != PolicyMode::Ask {
        return Err(InferenceError::Forbidden);
    }
    let refused = sqlx::query_scalar::<_, Uuid>(
        "SELECT id FROM public.service_action_authorizations
         WHERE agent_id = $1 AND context_key = $2 AND source = 'mcp' AND runtime = 'internal'
           AND capability_kind = 'tool' AND capability_name = $8 AND connection_id = $3
           AND fingerprint = $4 AND configuration_fingerprint = $5 AND policy_version = $6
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
            preview, encrypted_arguments, notification_due_at
         ) VALUES ($1,$2,$3,$4,$5,$6,'mcp','tool',$15,'internal',$7,$8,$9,$10,$11,'ask','pending',$12,$13,$14,clock_timestamp())
         ON CONFLICT (operation_key) DO NOTHING RETURNING id",
    ).bind(id).bind(&snapshot.operation_key).bind(proposal.agent_id).bind(snapshot.owner.user_id)
     .bind(proposal.scope.service_id).bind(proposal.scope.connection_id).bind(&snapshot.context_key)
     .bind(&snapshot.fingerprint).bind(&snapshot.configuration_fingerprint).bind(&snapshot.remember_fingerprint)
     .bind(snapshot.policy_source).bind(snapshot.owner.authorization_version).bind(preview)
     .bind(encryption.encrypt(&snapshot.arguments)).bind(name).fetch_optional(&mut **db).await.map_err(storage)?;
    if inserted != Some(id) {
        return Err(InferenceError::Forbidden);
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

    fn outcome(self, read: DirectoryRead) -> Result<ApprovalOutcome, InferenceError> {
        match (read, self.members_v1) {
            (DirectoryRead::List, None) | (DirectoryRead::Members, Some(MembersOutcome::Page)) => {
                Ok(ApprovalOutcome::Completed(self.content))
            }
            (DirectoryRead::Members, Some(MembersOutcome::TeamNotFound))
                if self.content == DirectoryReadOutcome::TeamNotFound.content() =>
            {
                Ok(ApprovalOutcome::CompletedMissing)
            }
            _ => Err(InferenceError::Forbidden),
        }
    }
}

/// Serialize on the exact approval row until the read and its durable receipt
/// are ready. The read is local SQL. It never leaves an externally uncertain
/// dispatch and the caller can commit the resulting Deep checkpoint atomically.
pub(crate) async fn complete(
    db: &mut Tx<'_>,
    encryption: &Encryption,
    proposal: &DirectoryApprovalProposal,
    request_id: Uuid,
) -> Result<ApprovalOutcome, InferenceError> {
    let snapshot = snapshot(db, encryption, proposal).await?;
    let row = locked_row(db, proposal, &snapshot, Some(request_id))
        .await?
        .ok_or(InferenceError::Forbidden)?;
    let state = row.request(encryption, proposal, &snapshot)?.status;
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
        return receipt.outcome(proposal.read());
    }

    let binding = Binding {
        service_id: proposal.scope.service_id,
        connection_id: proposal.scope.connection_id,
    };
    let read = proposal.read();
    let outcome = proposal.arguments.execute(db, binding).await?;
    let members_v1 = match (read, &outcome) {
        (DirectoryRead::List, _) => None,
        (DirectoryRead::Members, DirectoryReadOutcome::Page(_)) => Some(MembersOutcome::Page),
        (DirectoryRead::Members, DirectoryReadOutcome::TeamNotFound) => {
            Some(MembersOutcome::TeamNotFound)
        }
        (DirectoryRead::Agents, _) => return Err(InferenceError::Forbidden),
    };
    let receipt = DirectoryReceipt {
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
         WHERE id = $1 AND status = 'approved' AND decision_source = 'human'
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
