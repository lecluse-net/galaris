//! Native Claude Deep suspension owned by the conversation domain.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sqlx::{Acquire, Postgres, Transaction};
use uuid::Uuid;

use crate::{
    app::{
        harness::checkpoint::{
            Checkpoint,
            effects::{EffectCall, EffectJournal, EffectPolicy, Receipt, Recovery},
        },
        harness::claude::PendingToolSession,
        harness::contracts::InferenceError,
        messenger::native_reply::lock_text_room,
        services::team_directory::{
            self, DirectoryRead, PolicyScope,
            approval::{
                self, ApprovalProof, ApprovalStatus, DeepContext, DirectoryApprovalInput,
                DirectoryApprovalProposal,
            },
        },
    },
    core::params::crypto::Encryption,
};

use super::{
    deep_tools::{accounting, valid_call_id, verify_list_prefix},
    execution::{claude_history::History, deep_event},
    inference::{DeepClaim, DeepDriver, authorize_deep, authorize_deep_parked},
};

mod cancel;
pub(crate) use cancel::{cancel_parked_for, cancel_waiting};
mod history;
pub(crate) use history::{cancellation_matches_for, history_matches_for};
mod inactive;
pub(crate) use inactive::closed_waiting_evidence;
mod resolve;
pub(crate) use resolve::{answer_parked_for, resolve_waiting};
mod resume;
pub(crate) mod service_deleted;
pub(super) use resume::{lock_resume_owner, verify_terminal_resume};
pub(crate) use resume::{open_resume, prepare_resume};
#[cfg(test)]
mod tests;

type Tx<'a> = Transaction<'a, Postgres>;

const WAITING: &str = "waiting_for_authorization";
const CLAUDE_CHECKPOINT: &str = "galaris.claude-effects/v1";
// The retained CLI graph is bounded at 4 MiB before JSON string escaping.
const MAX_WAIT_BYTES: usize = 9 * 1024 * 1024;
const MAX_SEALED_WAIT_BYTES: usize = 2 * MAX_WAIT_BYTES;

mod directory_read {
    use super::{Deserialize, DirectoryRead};
    use serde::{Deserializer, Serializer, de::Error};

    pub(super) fn default_list() -> DirectoryRead {
        DirectoryRead::List
    }

    pub(super) fn is_list(read: &DirectoryRead) -> bool {
        *read == default_list()
    }

    pub(super) fn serialize<S: Serializer>(
        read: &DirectoryRead,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(read.name())
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<DirectoryRead, D::Error> {
        let name = String::deserialize(deserializer)?;
        DirectoryRead::from_name(&name)
            .ok_or_else(|| D::Error::custom("Unknown directory approval tool"))
    }
}

/// Arguments paired by the SDK hook and MCP callback. The provider ID is
/// evidence for the original invocation, never an authorization credential.
#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DirectoryCall {
    pub(crate) provider_id: String,
    pub(crate) arguments: Map<String, Value>,
}

pub(crate) type TeamListCall = DirectoryCall;
pub(crate) type TeamMembersCall = DirectoryCall;

impl DirectoryCall {
    fn input(&self, read: DirectoryRead) -> Result<DirectoryApprovalInput, InferenceError> {
        if !valid_call_id(&self.provider_id) {
            return Err(InferenceError::InvalidRequest(
                "Invalid Claude tool call identifier.",
            ));
        }
        let value = Value::Object(self.arguments.clone());
        if !read.valid_arguments(&value) {
            return Err(InferenceError::InvalidRequest(
                "Invalid team directory arguments.",
            ));
        }
        match read {
            DirectoryRead::List => serde_json::from_value(value).map(DirectoryApprovalInput::List),
            DirectoryRead::Members => {
                serde_json::from_value(value).map(DirectoryApprovalInput::Members)
            }
            DirectoryRead::Agents => {
                serde_json::from_value(value).map(DirectoryApprovalInput::Agents)
            }
        }
        .map_err(|_| InferenceError::Storage)
    }

    fn effect(&self, read: DirectoryRead, submission_id: Uuid, operation_id: Uuid) -> EffectCall {
        EffectCall {
            operation_id,
            turn_id: submission_id,
            tool_call_id: self.provider_id.clone(),
            tool_name: read.name().into(),
            arguments: self.arguments.clone(),
            policy: EffectPolicy::Read,
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Pending {
    claim: DeepClaim,
    room_id: Uuid,
    requester_user_id: i32,
    service_id: i32,
    connection_id: i32,
    operation_id: Uuid,
    request_id: Uuid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    approval_proof: Option<ApprovalProof>,
    tool_calls_used: u64,
    #[serde(
        default = "directory_read::default_list",
        skip_serializing_if = "directory_read::is_list",
        with = "directory_read"
    )]
    read: DirectoryRead,
    call: DirectoryCall,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    list_prefix: Option<ListPrefix>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tape: Option<PendingToolSession>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    resolution: Option<Resolution>,
}

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(tag = "format", deny_unknown_fields)]
enum ListPrefix {
    #[serde(rename = "galaris.claude-list-prefix/v1")]
    V1 { checkpoint: String, calls: u64 },
}

impl ListPrefix {
    fn valid(&self, read: DirectoryRead, total: u64) -> bool {
        let Self::V1 { checkpoint, calls } = self;
        read != DirectoryRead::List
            && !checkpoint.is_empty()
            && checkpoint.len() <= MAX_SEALED_WAIT_BYTES
            && *calls > 0
            && calls.checked_add(1) == Some(total)
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(tag = "decision", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Resolution {
    Approved { content: String },
    ApprovedMissing,
    Denied,
}

impl Resolution {
    fn approved(&self) -> bool {
        !matches!(self, Self::Denied)
    }

    fn receipt(&self, pending: &Pending) -> Value {
        match self {
            Self::Approved { content } => json!({
                "request_id": pending.request_id,
                "binding": {"service_id": pending.service_id, "connection_id": pending.connection_id},
                "content": content,
            }),
            Self::ApprovedMissing => json!({
                "request_id": pending.request_id,
                "binding": {"service_id": pending.service_id, "connection_id": pending.connection_id},
                "outcome": "team_not_found",
            }),
            Self::Denied => json!({"request_id": pending.request_id, "denied": true}),
        }
    }
}

impl Pending {
    fn scope(&self) -> PolicyScope {
        PolicyScope {
            service_id: self.service_id,
            connection_id: self.connection_id,
        }
    }

    fn matches_admission(&self, admission: &Value) -> bool {
        admission["claim"] == json!(self.claim.lease_token)
            && admission["tool_calls_used"].as_u64() == Some(self.tool_calls_used)
            && admission["tool_call_limit"]
                .as_u64()
                .is_some_and(|limit| self.tool_calls_used <= limit)
    }

    fn proposal(&self) -> Result<DirectoryApprovalProposal, InferenceError> {
        Ok(DirectoryApprovalProposal {
            agent_id: self.claim.agent_id,
            operation_id: self.operation_id,
            context: DeepContext {
                session_id: self.claim.session_id,
                submission_id: self.claim.submission_id,
                room_id: self.room_id,
                requester_user_id: self.requester_user_id,
            }
            .into(),
            scope: self.scope(),
            arguments: self.call.input(self.read)?,
        })
    }

    fn seal(&self, encryption: &Encryption) -> Result<String, InferenceError> {
        self.seal_with_lease(encryption, None)
    }

    fn seal_with_lease(
        &self,
        encryption: &Encryption,
        lease: Option<Uuid>,
    ) -> Result<String, InferenceError> {
        let effect = self
            .call
            .effect(self.read, self.claim.submission_id, self.operation_id);
        let mut journal =
            EffectJournal::new(self.claim.submission_id).map_err(|_| InferenceError::Storage)?;
        journal
            .prepare(effect.clone())
            .map_err(|_| InferenceError::Storage)?;
        journal
            .defer_authorization(&effect, self.request_id)
            .map_err(|_| InferenceError::Storage)?;
        let status = match self.resolution.as_ref() {
            None => WAITING,
            Some(resolution @ (Resolution::Approved { .. } | Resolution::ApprovedMissing)) => {
                journal
                    .approve(&effect, self.request_id)
                    .map_err(|_| InferenceError::Storage)?;
                journal
                    .start(&effect)
                    .map_err(|_| InferenceError::Storage)?;
                journal
                    .complete(&effect, Receipt::Returned(resolution.receipt(self)))
                    .map_err(|_| InferenceError::Storage)?;
                "completed"
            }
            Some(resolution @ Resolution::Denied) => {
                journal
                    .reject_before_dispatch(
                        &effect,
                        Some(self.request_id),
                        resolution.receipt(self),
                    )
                    .map_err(|_| InferenceError::Storage)?;
                "rejected"
            }
        };
        let snapshot = json!({
            "driver_code": self.claim.driver.code(),
            "runtime_run_id": self.claim.submission_id,
            "status": if lease.is_some() { "running" } else { WAITING },
            "data": {
                "format": CLAUDE_CHECKPOINT,
                "deep_session": self.claim.session_id,
                "effects": [{
                    "operation_id": self.operation_id,
                    "tool_call_id": effect.tool_call_id,
                    "tool_name": effect.tool_name,
                    "effect_policy": "read",
                    "status": status,
                }],
                "rust_effect_journal": journal,
                "rust_pending_team_list": self,
                "rust_resume_lease": lease,
            },
        });
        let plaintext = serde_json::to_string(&snapshot).map_err(|_| InferenceError::Storage)?;
        if plaintext.len() > MAX_WAIT_BYTES {
            return Err(InferenceError::Storage);
        }
        Ok(encryption.encrypt(&plaintext))
    }

    fn read(
        encryption: &Encryption,
        stored: &str,
        session_id: Uuid,
        submission_id: Uuid,
    ) -> Result<Self, InferenceError> {
        Self::read_with_lease(encryption, stored, session_id, submission_id, None)
    }

    fn read_with_lease(
        encryption: &Encryption,
        stored: &str,
        session_id: Uuid,
        submission_id: Uuid,
        lease: Option<Uuid>,
    ) -> Result<Self, InferenceError> {
        if stored.len() > MAX_SEALED_WAIT_BYTES {
            return Err(InferenceError::Forbidden);
        }
        let checkpoint = Checkpoint::read_encrypted(
            stored,
            encryption,
            DeepDriver::ClaudeEmbedded.code(),
            &submission_id.to_string(),
        )
        .map_err(|_| InferenceError::Forbidden)?;
        if checkpoint.status() != if lease.is_some() { "running" } else { WAITING } {
            return Err(InferenceError::Forbidden);
        }
        let mut payload = checkpoint.into_value();
        let pending: Self =
            serde_json::from_value(payload["data"]["rust_pending_team_list"].take())
                .map_err(|_| InferenceError::Forbidden)?;
        if payload["data"]["deep_session"] != json!(session_id)
            || payload["data"]["rust_resume_lease"] != json!(lease)
            || pending.claim.session_id != session_id
            || pending.claim.submission_id != submission_id
            || pending.claim.driver != DeepDriver::ClaudeEmbedded
            || pending.claim.lease_token.is_nil()
            || pending.request_id.is_nil()
            || pending.requester_user_id <= 0
            || pending.service_id <= 0
            || pending.connection_id <= 0
            || pending.room_id.is_nil()
            || pending.tool_calls_used == 0
            || pending.call.input(pending.read).is_err()
            || pending.list_prefix.as_ref().is_some_and(|prefix| {
                pending.tape.is_none() || !prefix.valid(pending.read, pending.tool_calls_used)
            })
            || (pending.resolution == Some(Resolution::ApprovedMissing)
                && pending.read != DirectoryRead::Members)
        {
            return Err(InferenceError::Forbidden);
        }
        if let Some(tape) = &pending.tape {
            if tape.read() != pending.read {
                return Err(InferenceError::Forbidden);
            }
            tape.prior_tools(&pending.call.provider_id, &pending.call.arguments)
                .map_err(|_| InferenceError::Forbidden)?;
        }
        let journal =
            EffectJournal::read(payload["data"]["rust_effect_journal"].take(), submission_id)
                .map_err(|_| InferenceError::Forbidden)?;
        let call = pending
            .call
            .effect(pending.read, submission_id, pending.operation_id);
        // A parked approval seals only the proposed operation. Earlier reads
        // belong to the independently checked list prefix. Never discard an
        // extra unresolved operation when materializing this continuation.
        if journal.calls().len() != 1
            || journal
                .authorization_request(&call)
                .map_err(|_| InferenceError::Forbidden)?
                .is_some_and(|id| id != pending.request_id)
        {
            return Err(InferenceError::Forbidden);
        }
        let valid = match (pending.resolution.as_ref(), journal.recovery(&call)) {
            (None, Ok(Recovery::WaitForAuthorization { request_id })) => {
                request_id == pending.request_id
            }
            (Some(resolution), Ok(Recovery::ReuseReceipt { receipt, success })) => {
                success == resolution.approved() && *receipt == resolution.receipt(&pending)
            }
            _ => false,
        };
        if !valid {
            return Err(InferenceError::Forbidden);
        }
        Ok(pending)
    }
}

/// Reserve the Services decision and retire the exact running lease in one
/// savepoint. This entry point stays disconnected from SDK callbacks until
/// continuation and approval transport are qualified.
#[cfg(test)]
pub(crate) async fn reserve_and_park(
    db: &mut Tx<'_>,
    encryption: &Encryption,
    claim: &DeepClaim,
    call: TeamListCall,
) -> Result<Uuid, InferenceError> {
    park(db, encryption, claim, None, DirectoryRead::List, call, None).await
}

pub(crate) async fn reserve_scoped_and_park_with_tape(
    db: &mut Tx<'_>,
    encryption: &Encryption,
    claim: &DeepClaim,
    scope: PolicyScope,
    call: TeamListCall,
    tape: PendingToolSession,
) -> Result<Uuid, InferenceError> {
    park(
        db,
        encryption,
        claim,
        Some(scope),
        DirectoryRead::List,
        call,
        Some(tape),
    )
    .await
}

pub(crate) async fn reserve_agents_and_park_with_tape(
    db: &mut Tx<'_>,
    encryption: &Encryption,
    claim: &DeepClaim,
    scope: PolicyScope,
    call: DirectoryCall,
    tape: PendingToolSession,
) -> Result<Uuid, InferenceError> {
    park(
        db,
        encryption,
        claim,
        Some(scope),
        DirectoryRead::Agents,
        call,
        Some(tape),
    )
    .await
}

pub(crate) async fn reserve_members_and_park_with_tape(
    db: &mut Tx<'_>,
    encryption: &Encryption,
    claim: &DeepClaim,
    scope: PolicyScope,
    call: TeamMembersCall,
    tape: PendingToolSession,
) -> Result<Uuid, InferenceError> {
    park(
        db,
        encryption,
        claim,
        Some(scope),
        DirectoryRead::Members,
        call,
        Some(tape),
    )
    .await
}

async fn park(
    db: &mut Tx<'_>,
    encryption: &Encryption,
    claim: &DeepClaim,
    expected_scope: Option<PolicyScope>,
    read: DirectoryRead,
    call: DirectoryCall,
    tape: Option<PendingToolSession>,
) -> Result<Uuid, InferenceError> {
    let mut scoped = db.begin().await.map_err(|_| InferenceError::Storage)?;
    let request_id = reserve_in(
        &mut scoped,
        encryption,
        claim,
        expected_scope,
        read,
        call,
        tape,
    )
    .await?;
    scoped.commit().await.map_err(|_| InferenceError::Storage)?;
    Ok(request_id)
}

async fn reserve_in(
    db: &mut Tx<'_>,
    encryption: &Encryption,
    claim: &DeepClaim,
    expected_scope: Option<PolicyScope>,
    read: DirectoryRead,
    call: DirectoryCall,
    tape: Option<PendingToolSession>,
) -> Result<Uuid, InferenceError> {
    call.input(read)?;
    if claim.driver != DeepDriver::ClaudeEmbedded {
        return Err(InferenceError::Forbidden);
    }
    let room_id = lock_native_room(db, claim).await?;
    approval::lock_approval_owner(db, claim.agent_id).await?;
    let (state, checkpoint, admission): (String, Option<String>, Option<Value>) = sqlx::query_as(
        "SELECT state, encrypted_checkpoint, inference_admission
         FROM public.deep_submissions WHERE id = $1 AND session_id = $2
           AND NOT stop_requested AND response_message_id IS NULL FOR NO KEY UPDATE",
    )
    .bind(claim.submission_id)
    .bind(claim.session_id)
    .fetch_optional(&mut **db)
    .await
    .map_err(|_| InferenceError::Storage)?
    .ok_or(InferenceError::Forbidden)?;
    if state == "waiting_approval" {
        let pending = Pending::read(
            encryption,
            checkpoint.as_deref().ok_or(InferenceError::Forbidden)?,
            claim.session_id,
            claim.submission_id,
        )?;
        if pending.room_id != room_id
            || pending.read != read
            || pending.call != call
            || pending.claim != *claim
            || expected_scope.is_some_and(|scope| scope != pending.scope())
            || (tape.is_some() && pending.tape.is_none())
        {
            return Err(InferenceError::Forbidden);
        }
        return holds_request_for(
            db,
            encryption,
            claim.agent_id,
            claim.session_id,
            claim.submission_id,
            pending.request_id,
            pending.scope(),
            None,
            read,
        )
        .await?
        .then_some(pending.request_id)
        .ok_or(InferenceError::Forbidden);
    }
    let current = authorize_deep(db, claim, Some(encryption)).await?;
    let requester_user_id = current.requester_user_id.ok_or(InferenceError::Forbidden)?;
    if current.room_id != room_id {
        return Err(InferenceError::Forbidden);
    }
    let mut admission = admission.ok_or(InferenceError::Forbidden)?;
    let tool_calls_used = reserve_read_budget(&mut admission)?;
    let list_prefix = checkpoint.as_ref().map(|checkpoint| ListPrefix::V1 {
        checkpoint: checkpoint.clone(),
        calls: tool_calls_used - 1,
    });
    if list_prefix
        .as_ref()
        .is_some_and(|prefix| tape.is_none() || !prefix.valid(read, tool_calls_used))
    {
        return Err(InferenceError::Forbidden);
    }
    let scope = team_directory::lock_proposal_scope(db, claim.agent_id, read).await?;
    if expected_scope.is_some_and(|expected| expected != scope) {
        return Err(InferenceError::Forbidden);
    }
    if let Some(tape) = &tape {
        validate_tape(
            db,
            encryption,
            claim,
            requester_user_id,
            read,
            &call,
            tape,
            list_prefix.as_ref(),
        )
        .await?;
    }
    let mut pending = Pending {
        claim: claim.clone(),
        room_id,
        requester_user_id,
        service_id: scope.service_id,
        connection_id: scope.connection_id,
        operation_id: Uuid::new_v4(),
        request_id: Uuid::nil(),
        approval_proof: None,
        tool_calls_used,
        read,
        call,
        list_prefix,
        tape,
        resolution: None,
    };
    let reserved = approval::reserve(db, encryption, &pending.proposal()?).await?;
    if reserved.status != ApprovalStatus::Pending {
        return Err(InferenceError::Forbidden);
    }
    pending.request_id = reserved.id;
    pending.approval_proof = Some(reserved.proof.ok_or(InferenceError::Storage)?);
    let sealed = pending.seal(encryption)?;
    let updated = sqlx::query(
        "UPDATE public.deep_submissions SET state = 'waiting_approval', encrypted_checkpoint = $3,
             inference_admission = $4, lease_token = NULL, lease_until = NULL
         WHERE id = $1 AND lease_token = $2 AND lease_until > clock_timestamp()
           AND state = 'running' AND NOT stop_requested
           AND encrypted_checkpoint IS NOT DISTINCT FROM $5",
    )
    .bind(claim.submission_id)
    .bind(claim.lease_token)
    .bind(sealed)
    .bind(admission)
    .bind(checkpoint)
    .execute(&mut **db)
    .await
    .map_err(|_| InferenceError::Storage)?;
    if updated.rows_affected() != 1 {
        return Err(InferenceError::Forbidden);
    }
    Ok(pending.request_id)
}

async fn lock_native_room(db: &mut Tx<'_>, claim: &DeepClaim) -> Result<Uuid, InferenceError> {
    let room_id: Uuid = sqlx::query_scalar(
        "SELECT room_id FROM public.deep_sessions WHERE id = $1 AND agent_id = $2
           AND driver_code = 'claude_embedded' AND closed_at IS NULL
           AND target#>'{metadata,rust_native_text}' = 'true'::jsonb",
    )
    .bind(claim.session_id)
    .bind(claim.agent_id)
    .fetch_optional(&mut **db)
    .await
    .map_err(|_| InferenceError::Storage)?
    .ok_or(InferenceError::Forbidden)?;
    if !lock_text_room(db, room_id).await? {
        return Err(InferenceError::Forbidden);
    }
    Ok(room_id)
}

async fn validate_tape(
    db: &mut Tx<'_>,
    encryption: &Encryption,
    claim: &DeepClaim,
    requester: i32,
    read: DirectoryRead,
    call: &DirectoryCall,
    tape: &PendingToolSession,
    list_prefix: Option<&ListPrefix>,
) -> Result<(), InferenceError> {
    if tape.read() != read {
        return Err(InferenceError::Forbidden);
    }
    let prior = tape
        .prior_tools(&call.provider_id, &call.arguments)
        .map_err(|_| InferenceError::Forbidden)?;
    let history: Option<String> = sqlx::query_scalar(
        "SELECT native_history FROM public.deep_sessions WHERE id = $1 AND agent_id = $2 FOR SHARE",
    )
    .bind(claim.session_id)
    .bind(claim.agent_id)
    .fetch_one(&mut **db)
    .await
    .map_err(|_| InferenceError::Storage)?;
    let retained = match history {
        Some(sealed) => {
            let history = History::read(
                encryption,
                &sealed,
                claim.session_id,
                claim.agent_id,
                requester,
            )?;
            if history.tape.id != tape.id() {
                return Err(InferenceError::Forbidden);
            }
            history.tape.tools()?
        }
        None => Vec::new(),
    };
    if let Some(ListPrefix::V1 { checkpoint, calls }) = list_prefix {
        // A proposal can include List reads from this turn. Previously saved
        // tool history belongs to a different receipt and stays fenced.
        if !retained.is_empty() || read == DirectoryRead::List {
            return Err(InferenceError::Forbidden);
        }
        verify_list_prefix(db, encryption, claim, checkpoint, &prior, *calls).await
    } else {
        (retained == prior)
            .then_some(())
            .ok_or(InferenceError::Forbidden)
    }
}

fn reserve_read_budget(admission: &mut Value) -> Result<u64, InferenceError> {
    let used = admission["tool_calls_used"]
        .as_u64()
        .ok_or(InferenceError::Forbidden)?;
    let limit = admission["tool_call_limit"]
        .as_u64()
        .ok_or(InferenceError::Forbidden)?;
    if used >= limit {
        return Err(InferenceError::BudgetExhausted);
    }
    let reserved = used + 1;
    admission["tool_calls_used"] = json!(reserved);
    Ok(reserved)
}

/// Record a local terminal failure under the exact parked source, while
/// retaining the existing approval proof or its exact settled replacement.
pub(super) async fn fail_waiting_approval(
    db: &mut Tx<'_>,
    original: &DeepClaim,
    waiting_checkpoint: &str,
    room_id: Uuid,
    requester: i32,
    code: &str,
    updated_checkpoint: Option<&str>,
) -> Result<(), InferenceError> {
    let updated = sqlx::query(
        "UPDATE public.deep_submissions d SET state='failed',
             encrypted_checkpoint=coalesce($8,d.encrypted_checkpoint) FROM public.deep_sessions s
         WHERE d.id=$1 AND d.session_id=$2 AND d.session_id=s.id AND s.closed_at IS NULL
           AND d.state='waiting_approval' AND d.lease_token IS NULL AND d.lease_until IS NULL
           AND NOT d.stop_requested AND d.response_message_id IS NULL AND d.inference_admission->>'claim'=$3
           AND d.encrypted_checkpoint=$4 AND s.room_id=$5 AND s.requester_user_id=$6 AND s.agent_id=$7",
    )
    .bind(original.submission_id)
    .bind(original.session_id)
    .bind(original.lease_token.to_string())
    .bind(waiting_checkpoint)
    .bind(room_id)
    .bind(requester)
    .bind(original.agent_id)
    .bind(updated_checkpoint)
    .execute(&mut **db)
    .await
    .map_err(|_| InferenceError::Storage)?;
    if updated.rows_affected() != 1 {
        return Err(InferenceError::Forbidden);
    }
    accounting::reject_pending(db, original.submission_id).await?;
    deep_event(
        db,
        original.submission_id,
        "failure",
        json!({"code":code,"http_status":null}),
    )
    .await?;
    crate::app::llm::store::profile_controls::deep_approval_failed(db, original, requester).await
}

/// Confirm the exact pending Deep lineage for Services' already scoped human
/// read. A running, closed, replaced or unrelated submission never matches.
#[cfg(test)]
pub(crate) async fn holds_request(
    db: &mut Tx<'_>,
    encryption: &Encryption,
    agent_id: i32,
    session_id: Uuid,
    submission_id: Uuid,
    request_id: Uuid,
    scope: PolicyScope,
    expected_requester: Option<i32>,
) -> Result<bool, InferenceError> {
    holds_request_for(
        db,
        encryption,
        agent_id,
        session_id,
        submission_id,
        request_id,
        scope,
        expected_requester,
        DirectoryRead::List,
    )
    .await
}

async fn holds_request_for(
    db: &mut Tx<'_>,
    encryption: &Encryption,
    agent_id: i32,
    session_id: Uuid,
    submission_id: Uuid,
    request_id: Uuid,
    scope: PolicyScope,
    expected_requester: Option<i32>,
    read: DirectoryRead,
) -> Result<bool, InferenceError> {
    Ok(parked_proposal_for(
        db,
        encryption,
        agent_id,
        session_id,
        submission_id,
        request_id,
        scope,
        expected_requester,
        read,
    )
    .await?
    .is_some())
}

pub(crate) async fn parked_proposal_for(
    db: &mut Tx<'_>,
    encryption: &Encryption,
    agent_id: i32,
    session_id: Uuid,
    submission_id: Uuid,
    request_id: Uuid,
    scope: PolicyScope,
    expected_requester: Option<i32>,
    read: DirectoryRead,
) -> Result<Option<(DirectoryApprovalProposal, Option<ApprovalProof>)>, InferenceError> {
    let row: Option<(String, Uuid, i32, Value)> = sqlx::query_as(
        "SELECT d.encrypted_checkpoint, s.room_id, s.requester_user_id, d.inference_admission
         FROM public.deep_submissions d JOIN public.deep_sessions s ON s.id = d.session_id
         WHERE d.id = $1 AND s.id = $2 AND s.agent_id = $3 AND s.closed_at IS NULL
           AND s.driver_code = 'claude_embedded'
           AND s.target#>'{metadata,rust_native_text}' = 'true'::jsonb
           AND d.state = 'waiting_approval' AND d.lease_token IS NULL AND d.lease_until IS NULL
           AND NOT d.stop_requested AND d.encrypted_checkpoint IS NOT NULL
           AND jsonb_typeof(d.inference_admission) = 'object'",
    )
    .bind(submission_id)
    .bind(session_id)
    .bind(agent_id)
    .fetch_optional(&mut **db)
    .await
    .map_err(|_| InferenceError::Storage)?;
    let Some((sealed, room_id, requester_id, admission)) = row else {
        return Ok(None);
    };
    let Ok(pending) = Pending::read(encryption, &sealed, session_id, submission_id) else {
        return Ok(None);
    };
    if pending.request_id != request_id
        || pending.read != read
        || pending.scope() != scope
        || pending.room_id != room_id
        || pending.requester_user_id != requester_id
        || pending.claim.agent_id != agent_id
        || expected_requester.is_some_and(|expected| expected != requester_id)
        || !pending.matches_admission(&admission)
    {
        return Ok(None);
    }
    match authorize_deep_parked(db, &pending.claim, encryption).await {
        Ok((room, requester)) if room == room_id && requester == requester_id => {}
        Ok(_) | Err(InferenceError::Forbidden | InferenceError::Unavailable(_)) => {
            return Ok(None);
        }
        Err(error) => return Err(error),
    }
    let unchanged: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM public.deep_submissions WHERE id = $1 AND encrypted_checkpoint = $2)",
    ).bind(submission_id).bind(sealed).fetch_one(&mut **db).await.map_err(|_| InferenceError::Storage)?;
    if unchanged {
        Ok(Some((pending.proposal()?, pending.approval_proof)))
    } else {
        Ok(None)
    }
}

/// Caller acquires the native room first and, for decisions, the Services
/// approval owner before taking the waiting submission lock.
async fn load_waiting(
    db: &mut Tx<'_>,
    encryption: &Encryption,
    room_id: Uuid,
    submission_id: Uuid,
) -> Result<Option<Pending>, InferenceError> {
    let row: Option<(Uuid, i32, i32, String, Value)> = sqlx::query_as(
        "SELECT s.id, s.agent_id, s.requester_user_id, d.encrypted_checkpoint, d.inference_admission
         FROM public.deep_sessions s JOIN public.deep_submissions d ON d.session_id = s.id
         WHERE d.id = $1 AND s.room_id = $2 AND s.closed_at IS NULL
           AND s.driver_code = 'claude_embedded'
           AND s.target#>'{metadata,rust_native_text}' = 'true'::jsonb
           AND d.state = 'waiting_approval' AND d.lease_token IS NULL AND d.lease_until IS NULL
           AND NOT d.stop_requested AND d.response_message_id IS NULL
           AND d.encrypted_checkpoint IS NOT NULL AND jsonb_typeof(d.inference_admission) = 'object'
         FOR NO KEY UPDATE OF s, d",
    ).bind(submission_id).bind(room_id).fetch_optional(&mut **db)
     .await.map_err(|_| InferenceError::Storage)?;
    let Some((session_id, agent_id, requester_id, sealed, admission)) = row else {
        return Ok(None);
    };
    let pending = Pending::read(encryption, &sealed, session_id, submission_id)?;
    if pending.room_id != room_id
        || pending.claim.agent_id != agent_id
        || pending.requester_user_id != requester_id
        || !pending.matches_admission(&admission)
    {
        return Err(InferenceError::Forbidden);
    }
    let (active_room, active_requester) =
        authorize_deep_parked(db, &pending.claim, encryption).await?;
    if active_room != room_id || active_requester != requester_id {
        return Err(InferenceError::Forbidden);
    }
    Ok(Some(pending))
}
