//! Durable local MCP reads owned by an admitted Claude Deep submission.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::{
    app::{
        agent::directory as agent_directory,
        harness::contracts::{AIResult, InferenceError, MessageType},
        harness::{
            checkpoint::{
                Checkpoint,
                effects::{EffectCall, EffectJournal, EffectPolicy, Receipt, Recovery},
            },
            claude::ToolExchange,
        },
        services::team_directory::{self, DirectoryRead, DirectoryReadOutcome},
    },
    core::params::crypto::Encryption,
};

use super::inference::{DeepClaim, DeepDriver, authorize_deep};

type Tx<'a> = Transaction<'a, Postgres>;
const MAX_SNAPSHOT_BYTES: usize = 1_048_576;

pub(crate) mod accounting;
pub(crate) mod native;
#[cfg(test)]
mod tests;

pub(crate) struct DeepTeamDirectory {
    pool: PgPool,
    encryption: Arc<Encryption>,
    claim: DeepClaim,
    binding: team_directory::Binding,
    read: DirectoryRead,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ReadReceipt {
    binding: team_directory::Binding,
    content: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct TeamNotFoundReceipt {
    binding: team_directory::Binding,
    error: ReadError,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum ReadError {
    TeamNotFound,
}

#[derive(Deserialize, Serialize)]
#[serde(untagged)]
enum StoredReadReceipt {
    Page(ReadReceipt),
    TeamNotFound(TeamNotFoundReceipt),
}

impl StoredReadReceipt {
    fn new(
        read: DirectoryRead,
        binding: team_directory::Binding,
        outcome: &DirectoryReadOutcome,
    ) -> Result<Self, InferenceError> {
        match outcome {
            DirectoryReadOutcome::Page(content) => Ok(Self::Page(ReadReceipt {
                binding,
                content: content.clone(),
            })),
            DirectoryReadOutcome::TeamNotFound if read == DirectoryRead::Members => {
                Ok(Self::TeamNotFound(TeamNotFoundReceipt {
                    binding,
                    error: ReadError::TeamNotFound,
                }))
            }
            DirectoryReadOutcome::TeamNotFound => Err(InferenceError::Forbidden),
        }
    }

    fn binding(&self) -> team_directory::Binding {
        match self {
            Self::Page(receipt) => receipt.binding,
            Self::TeamNotFound(receipt) => receipt.binding,
        }
    }

    fn into_outcome(self, read: DirectoryRead) -> Result<DirectoryReadOutcome, InferenceError> {
        match self {
            Self::Page(receipt) => Ok(DirectoryReadOutcome::Page(receipt.content)),
            Self::TeamNotFound(_) if read == DirectoryRead::Members => {
                Ok(DirectoryReadOutcome::TeamNotFound)
            }
            Self::TeamNotFound(_) => Err(InferenceError::Forbidden),
        }
    }
}

impl DeepTeamDirectory {
    #[cfg(test)]
    pub(crate) fn new(
        pool: PgPool,
        encryption: Arc<Encryption>,
        claim: DeepClaim,
        binding: team_directory::Binding,
    ) -> Self {
        Self::new_for(pool, encryption, claim, binding, DirectoryRead::List)
    }

    pub(crate) fn new_for(
        pool: PgPool,
        encryption: Arc<Encryption>,
        claim: DeepClaim,
        binding: team_directory::Binding,
        read: DirectoryRead,
    ) -> Self {
        Self {
            pool,
            encryption,
            claim,
            binding,
            read,
        }
    }

    pub(crate) fn request_limit(&self) -> u32 {
        self.claim.request_limit.unwrap_or(1)
    }

    /// Discover only an enabled function on a still-admitted Deep run. The same
    /// checks run again before the tool executes or a receipt is disclosed.
    pub(crate) async fn initial_binding(
        db: &mut Tx<'_>,
        encryption: &Encryption,
        claim: &DeepClaim,
    ) -> Result<Option<team_directory::Binding>, InferenceError> {
        Self::initial_binding_for(db, encryption, claim, DirectoryRead::List).await
    }

    pub(crate) async fn initial_binding_for(
        db: &mut Tx<'_>,
        encryption: &Encryption,
        claim: &DeepClaim,
        read: DirectoryRead,
    ) -> Result<Option<team_directory::Binding>, InferenceError> {
        let (admission, checkpoint) = admission(db, encryption, claim).await?;
        if claim.request_limit.unwrap_or_default() < 2
            || remaining(&admission).is_err()
            || journal(checkpoint.as_deref(), encryption, claim).is_err()
        {
            return Ok(None);
        }
        match team_directory::authorize_read(db, claim.agent_id, read).await {
            Ok(binding) => Ok(Some(binding)),
            Err(InferenceError::Forbidden) => Ok(None),
            Err(error) => Err(error),
        }
    }

    pub(crate) async fn execute(
        &self,
        provider_call_id: &str,
        arguments: Map<String, Value>,
    ) -> Result<DirectoryReadOutcome, InferenceError> {
        let mut db = self
            .pool
            .begin()
            .await
            .map_err(|_| InferenceError::Storage)?;
        let result = self
            .execute_in(&mut db, provider_call_id, arguments)
            .await?;
        db.commit().await.map_err(|_| InferenceError::Storage)?;
        Ok(result)
    }

    async fn execute_in(
        &self,
        db: &mut Tx<'_>,
        provider_call_id: &str,
        arguments: Map<String, Value>,
    ) -> Result<DirectoryReadOutcome, InferenceError> {
        if !valid_call_id(provider_call_id) {
            return Err(InferenceError::InvalidRequest(
                "Invalid Claude tool call identifier.",
            ));
        }
        if !self.read.valid_arguments(&Value::Object(arguments.clone())) {
            return Err(InferenceError::InvalidRequest(
                "Invalid directory tool arguments.",
            ));
        }

        // Serialize sibling callbacks before any of them takes its shared lease
        // lock. The provider gateway only needs to read the checkpoint.
        sqlx::query(
            "SELECT pg_advisory_xact_lock(hashtextextended('galaris-deep-effects:' || $1, 0))",
        )
        .bind(self.claim.submission_id.to_string())
        .execute(&mut **db)
        .await
        .map_err(|_| InferenceError::Storage)?;
        let (mut admission, checkpoint) = admission(db, &self.encryption, &self.claim).await?;
        let binding = team_directory::authorize_read(db, self.claim.agent_id, self.read).await?;
        if binding != self.binding {
            return Err(InferenceError::Forbidden);
        }
        let mut journal = journal(checkpoint.as_deref(), &self.encryption, &self.claim)?;
        let call = EffectCall {
            operation_id: journal
                .operation_id(self.claim.submission_id, provider_call_id)
                .unwrap_or_else(Uuid::new_v4),
            turn_id: self.claim.submission_id,
            tool_call_id: provider_call_id.to_owned(),
            tool_name: self.read.name().into(),
            arguments,
            policy: EffectPolicy::Read,
        };
        match journal
            .recovery(&call)
            .map_err(|_| InferenceError::Forbidden)?
        {
            Recovery::ReuseReceipt {
                receipt,
                success: true,
            } => {
                let receipt: StoredReadReceipt = serde_json::from_value(receipt.clone())
                    .map_err(|_| InferenceError::Forbidden)?;
                if receipt.binding() != binding {
                    return Err(InferenceError::Forbidden);
                }
                let outcome = receipt.into_outcome(self.read)?;
                if !outcome_visible(db, self.read, &call.arguments, &outcome).await? {
                    return Err(InferenceError::Forbidden);
                }
                let active: bool = sqlx::query_scalar(
                    "SELECT lease_until > clock_timestamp() FROM public.deep_submissions WHERE id = $1",
                ).bind(self.claim.submission_id).fetch_one(&mut **db).await
                 .map_err(|_| InferenceError::Storage)?;
                if !active {
                    return Err(InferenceError::Forbidden);
                }
                return Ok(outcome);
            }
            Recovery::Prepare => {}
            _ => return Err(InferenceError::Forbidden),
        }
        admission["tool_calls_used"] = json!(remaining(&admission)?);

        // This read is entirely local. The permission check, query, budget debit
        // and completed receipt share one transaction, so an uncommitted attempt
        // cannot disclose a result or leave an uncertain external effect.
        journal
            .prepare(call.clone())
            .map_err(|_| InferenceError::Storage)?;
        journal.start(&call).map_err(|_| InferenceError::Storage)?;
        let outcome = binding.read(db, self.read, call.arguments.clone()).await?;
        let receipt = serde_json::to_value(StoredReadReceipt::new(self.read, binding, &outcome)?)
            .map_err(|_| InferenceError::Storage)?;
        journal
            .complete(&call, Receipt::Returned(receipt))
            .map_err(|_| InferenceError::Storage)?;
        let checkpoint = snapshot(&journal, &self.encryption, &self.claim)?;
        let updated = sqlx::query(
            "UPDATE public.deep_submissions SET inference_admission = $1, encrypted_checkpoint = $2
             WHERE id = $3 AND lease_token = $4 AND state = 'running' AND NOT stop_requested
               AND lease_until > clock_timestamp()",
        )
        .bind(admission)
        .bind(checkpoint)
        .bind(self.claim.submission_id)
        .bind(self.claim.lease_token)
        .execute(&mut **db)
        .await
        .map_err(|_| InferenceError::Storage)?;
        if updated.rows_affected() != 1 {
            return Err(InferenceError::Forbidden);
        }
        accounting::complete(db, &self.encryption, &call, outcome.succeeded()).await?;
        Ok(outcome)
    }
}

/// Verify that a successful terminal answer follows the exact authorized reads
/// committed by the current Claude execution. A legacy checkpoint stays closed.
pub(super) async fn validate_terminal_checkpoint(
    db: &mut Tx<'_>,
    encryption: &Encryption,
    claim: &DeepClaim,
    result: &AIResult,
) -> Result<bool, InferenceError> {
    let (admission, checkpoint): (Value, Option<String>) = sqlx::query_as(
        "SELECT inference_admission, encrypted_checkpoint FROM public.deep_submissions WHERE id = $1",
    ).bind(claim.submission_id).fetch_one(&mut **db).await.map_err(|_| InferenceError::Storage)?;
    let Some(checkpoint) = checkpoint else {
        return Ok(false);
    };
    if claim.driver != DeepDriver::ClaudeEmbedded
        || result.usage.tool_calls == 0
        || admission["tool_calls_used"].as_u64() != Some(result.usage.tool_calls)
    {
        return Err(InferenceError::Forbidden);
    }
    let journal = journal(Some(&checkpoint), encryption, claim)?;
    if let Some(first) = journal.calls().next()
        && let Ok(Recovery::ReuseReceipt { receipt, .. }) = journal.recovery(first)
        && receipt.get("native").is_some()
    {
        let requester = authorize_deep(db, claim, Some(encryption))
            .await?
            .requester_user_id
            .ok_or(InferenceError::Forbidden)?;
        let context = crate::app::mcp::native::Context::Deep {
            terminal_at: None,
            claim: claim.clone(),
            requester,
            key: Some(encryption.clone()),
        };
        let records = Box::pin(native::receipts(db, encryption, claim, &context)).await?;
        let messages: Vec<_> = result
            .messages
            .iter()
            .filter(|m| m.tool_call_external_id.is_some())
            .collect();
        if messages.len() != records.len()
            || messages.iter().zip(&records).any(|(m, r)| {
                m.tool_call_external_id.as_deref() != Some(r.call.tool_call_id.as_str())
                    || m.tool_name.as_deref() != Some(r.call.tool_name.as_str())
                    || m.success == r.rejected
                    || m.stream_complete != Some(true)
            })
        {
            return Err(InferenceError::Forbidden);
        }
        return Ok(true);
    }
    let mut verified = BTreeSet::new();
    let mut bindings = BTreeMap::new();
    let mut lists = Vec::new();
    let mut reported_missing = BTreeSet::new();
    for message in &result.messages {
        let read = message
            .tool_name
            .as_deref()
            .and_then(DirectoryRead::from_name);
        if !message.success && read != Some(DirectoryRead::Members) {
            continue;
        }
        if read.is_none() && message.tool_call_external_id.is_none() {
            continue;
        }
        let read = read.ok_or(InferenceError::Forbidden)?;
        let id = message
            .tool_call_external_id
            .as_deref()
            .ok_or(InferenceError::Forbidden)?;
        let arguments = message
            .tool_arguments
            .as_ref()
            .ok_or(InferenceError::Forbidden)?;
        let Some((operation, receipt)) =
            completed_read(&journal, claim.submission_id, id, read, arguments)?
        else {
            return Err(InferenceError::Forbidden);
        };
        let binding = match bindings.get(read.name()) {
            Some(&binding) => binding,
            None => {
                let binding = team_directory::authorize_read(db, claim.agent_id, read).await?;
                bindings.insert(read.name(), binding);
                binding
            }
        };
        if receipt.binding() != binding || !verified.insert(operation) {
            return Err(InferenceError::Forbidden);
        }
        let outcome = receipt.into_outcome(read)?;
        if outcome.content() != message.content
            || outcome.succeeded() != message.success
            || (!message.success
                && (message.message_type != MessageType::Tool || message.tool_result.is_some()))
            || !outcome_visible(db, read, arguments, &outcome).await?
        {
            return Err(InferenceError::Forbidden);
        }
        if read == DirectoryRead::List {
            lists.push(&message.content);
        } else if outcome == DirectoryReadOutcome::TeamNotFound {
            reported_missing.extend(arguments.get("team_id").and_then(Value::as_i64));
        }
    }
    if verified.len() as u64 != result.usage.tool_calls || verified.len() != journal.calls().len() {
        return Err(InferenceError::Forbidden);
    }
    for content in lists {
        if !current_list_visible(db, content, &reported_missing).await? {
            return Err(InferenceError::Forbidden);
        }
    }
    Ok(true)
}

fn completed_read(
    journal: &EffectJournal,
    submission: Uuid,
    id: &str,
    read: DirectoryRead,
    arguments: &Map<String, Value>,
) -> Result<Option<(Uuid, StoredReadReceipt)>, InferenceError> {
    let Some(operation_id) = journal.operation_id(submission, id) else {
        return Ok(None);
    };
    let call = EffectCall {
        operation_id,
        turn_id: submission,
        tool_call_id: id.into(),
        tool_name: read.name().into(),
        arguments: arguments.clone(),
        policy: EffectPolicy::Read,
    };
    let Recovery::ReuseReceipt {
        receipt,
        success: true,
    } = journal
        .recovery(&call)
        .map_err(|_| InferenceError::Forbidden)?
    else {
        return Ok(None);
    };
    let read = serde_json::from_value(receipt.clone()).map_err(|_| InferenceError::Forbidden)?;
    Ok(Some((operation_id, read)))
}

pub(crate) fn valid_call_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 200
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

/// Match the entire List history against committed reads of this submission.
/// The caller controls the exact locked checkpoint and admission count.
pub(super) async fn verify_list_prefix(
    db: &mut Tx<'_>,
    encryption: &Encryption,
    claim: &DeepClaim,
    checkpoint: &str,
    prefix: &[ToolExchange],
    expected_used: u64,
) -> Result<(), InferenceError> {
    if claim.driver != DeepDriver::ClaudeEmbedded
        || prefix.is_empty()
        || prefix.len() as u64 != expected_used
        || checkpoint.len() > 2 * MAX_SNAPSHOT_BYTES
    {
        return Err(InferenceError::Forbidden);
    }
    let journal = journal(Some(checkpoint), encryption, claim)?;
    let order = journal.operation_ids();
    if order.len() != prefix.len() {
        return Err(InferenceError::Forbidden);
    }
    let binding = team_directory::authorize_read(db, claim.agent_id, DirectoryRead::List).await?;
    for (pair, expected_operation) in prefix.iter().zip(order) {
        let Some((operation, receipt)) = completed_read(
            &journal,
            claim.submission_id,
            &pair.id,
            DirectoryRead::List,
            &pair.arguments,
        )?
        else {
            return Err(InferenceError::Forbidden);
        };
        if operation != expected_operation
            || receipt.binding() != binding
            || receipt.into_outcome(DirectoryRead::List)?.content() != pair.content
            || !directory_receipt_visible(db, &pair.content).await?
        {
            return Err(InferenceError::Forbidden);
        }
    }
    Ok(())
}

pub(crate) async fn verify_live_list_history(
    db: &mut Tx<'_>,
    encryption: &Encryption,
    claim: &DeepClaim,
    history: &[ToolExchange],
) -> Result<(), InferenceError> {
    let (admission, checkpoint) = admission(db, encryption, claim).await?;
    let used = admission["tool_calls_used"]
        .as_u64()
        .ok_or(InferenceError::Forbidden)?;
    match (checkpoint, used) {
        (None, 0) if history.is_empty() => Ok(()),
        (Some(checkpoint), used) => {
            verify_list_prefix(db, encryption, claim, &checkpoint, history, used).await
        }
        _ => Err(InferenceError::Forbidden),
    }
}

/// A regular resumed SDK turn may carry List exchanges from its validated
/// transcript as well as local reads from this submission. Never substitute
/// a historical receipt for a conflicting call in the current journal.
pub(crate) async fn verify_list_receipts(
    db: &mut Tx<'_>,
    encryption: &Encryption,
    claim: &DeepClaim,
    pairs: &[ToolExchange],
    reported_missing: &BTreeSet<i64>,
) -> Result<(), InferenceError> {
    if pairs.is_empty() {
        return Ok(());
    }
    let (_, checkpoint) = admission(db, encryption, claim).await?;
    let journal = journal(checkpoint.as_deref(), encryption, claim)?;
    let binding = team_directory::authorize_read(db, claim.agent_id, DirectoryRead::List).await?;
    let mut previous = None;
    for pair in pairs {
        if journal
            .operation_id(claim.submission_id, &pair.id)
            .is_none()
        {
            if previous.is_none() {
                previous = Some(
                    super::execution::claude_history::prior_list_reads(db, claim, encryption)
                        .await?,
                );
            }
            if previous.as_ref().is_some_and(|tools| tools.contains(pair)) {
                continue;
            }
            return Err(InferenceError::Forbidden);
        }
        let (_, receipt) = completed_read(
            &journal,
            claim.submission_id,
            &pair.id,
            DirectoryRead::List,
            &pair.arguments,
        )?
        .ok_or(InferenceError::Forbidden)?;
        if receipt.binding() != binding
            || receipt.into_outcome(DirectoryRead::List)?.content() != pair.content
            || !current_list_visible(db, &pair.content, reported_missing).await?
        {
            return Err(InferenceError::Forbidden);
        }
    }
    Ok(())
}

#[cfg(test)]
pub(crate) async fn validate_live_member_receipt(
    db: &mut Tx<'_>,
    encryption: &Encryption,
    claim: &DeepClaim,
    pair: &ToolExchange,
    is_error: bool,
) -> Result<bool, InferenceError> {
    validate_live_directory_receipt(
        db,
        encryption,
        claim,
        DirectoryRead::Members,
        pair,
        is_error,
    )
    .await
}

/// A provider may only receive the exact directory receipt from this live call.
/// Recheck which identities are visible without recomputing the historical page.
pub(crate) async fn validate_live_directory_receipt(
    db: &mut Tx<'_>,
    encryption: &Encryption,
    claim: &DeepClaim,
    read: DirectoryRead,
    pair: &ToolExchange,
    is_error: bool,
) -> Result<bool, InferenceError> {
    let (_, checkpoint) = admission(db, encryption, claim).await?;
    let Some(checkpoint) = checkpoint else {
        return Ok(false);
    };
    let journal = journal(Some(&checkpoint), encryption, claim)?;
    let Some((_, receipt)) = completed_read(
        &journal,
        claim.submission_id,
        &pair.id,
        read,
        &pair.arguments,
    )?
    else {
        return Ok(false);
    };
    let binding = team_directory::authorize_read(db, claim.agent_id, read).await?;
    if binding != receipt.binding() {
        return Ok(false);
    }
    let outcome = receipt.into_outcome(read)?;
    if outcome.content() != pair.content || outcome.succeeded() == is_error {
        return Ok(false);
    }
    outcome_visible(db, read, &pair.arguments, &outcome).await
}

async fn outcome_visible(
    db: &mut Tx<'_>,
    read: DirectoryRead,
    arguments: &Map<String, Value>,
    outcome: &DirectoryReadOutcome,
) -> Result<bool, InferenceError> {
    match (read, outcome) {
        (DirectoryRead::Members, DirectoryReadOutcome::Page(content)) => {
            member_receipt_visible(db, arguments, content).await
        }
        (DirectoryRead::Agents, DirectoryReadOutcome::Page(content)) => {
            agent_directory::receipt_visible(db, arguments, content).await
        }
        _ => Ok(true),
    }
}

#[derive(Deserialize)]
struct MembersReceiptScope {
    team: MembersTeam,
    items: Vec<MemberIdentity>,
}

#[derive(Deserialize)]
struct MembersTeam {
    id: i32,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum MemberIdentity {
    Agent { id: i32 },
    User { id: i32 },
}

pub(super) async fn member_receipt_visible(
    db: &mut Tx<'_>,
    arguments: &Map<String, Value>,
    receipt: &str,
) -> Result<bool, InferenceError> {
    let Ok(scope) = serde_json::from_str::<MembersReceiptScope>(receipt) else {
        return Ok(false);
    };
    let team_id = scope.team.id;
    if arguments.get("team_id").and_then(Value::as_i64) != Some(i64::from(team_id)) {
        return Ok(false);
    }
    if crate::core::team::lock_active_groups(db, &[team_id])
        .await
        .map_err(|_| InferenceError::Storage)?
        .is_empty() {
        return Ok(false);
    }
    let mut agents = Vec::new();
    let mut users = Vec::new();
    for member in scope.items {
        match member {
            MemberIdentity::Agent { id } => agents.push(id),
            MemberIdentity::User { id } => users.push(id),
        }
    }
    if !agents.is_empty() {
        let visible = crate::app::agent::lock_team_members(db, team_id, &agents)
            .await
            .map_err(|_| InferenceError::Storage)?;
        if visible.len() != agents.len() {
            return Ok(false);
        }
    }
    if users.is_empty() {
        return Ok(true);
    }
    let visible = crate::core::team::lock_member_users(db, team_id, &users)
        .await
        .map_err(|_| InferenceError::Storage)?;
    Ok(visible.len() == users.len())
}

/// Read old evidence without executing the tool or spending the current turn's budget.
pub(super) async fn validate_history_pair(
    db: &mut Tx<'_>,
    encryption: &Encryption,
    session_id: Uuid,
    agent_id: i32,
    submission_id: Uuid,
    pending_lease: Option<Uuid>,
    pair: &crate::app::harness::claude::ToolExchange,
) -> Result<bool, InferenceError> {
    let checkpoint: Option<String> = sqlx::query_scalar(
        "SELECT d.encrypted_checkpoint FROM public.deep_submissions d
         JOIN public.deep_sessions s ON s.id = d.session_id
         WHERE d.id = $1 AND s.id = $2 AND s.agent_id = $3 AND s.driver_code = 'claude_embedded'
           AND (($4::uuid IS NULL AND d.state = 'completed' AND d.response_message_id IS NOT NULL)
             OR (d.state = 'running' AND d.lease_token = $4 AND NOT d.stop_requested))
           AND d.encrypted_checkpoint IS NOT NULL
         FOR SHARE OF d, s",
    )
    .bind(submission_id)
    .bind(session_id)
    .bind(agent_id)
    .bind(pending_lease)
    .fetch_optional(&mut **db)
    .await
    .map_err(|_| InferenceError::Storage)?;
    let Some(checkpoint) = checkpoint else {
        return Ok(false);
    };
    let Ok(journal) = journal_bound(
        Some(&checkpoint),
        encryption,
        DeepDriver::ClaudeEmbedded,
        session_id,
        submission_id,
    ) else {
        return Ok(false);
    };
    let Some(operation_id) = journal.operation_id(submission_id, &pair.id) else {
        return Ok(false);
    };
    let call = EffectCall {
        operation_id,
        turn_id: submission_id,
        tool_call_id: pair.id.clone(),
        tool_name: team_directory::NAME.into(),
        arguments: pair.arguments.clone(),
        policy: EffectPolicy::Read,
    };
    let Ok(Recovery::ReuseReceipt {
        receipt,
        success: true,
    }) = journal.recovery(&call)
    else {
        return Ok(false);
    };
    let Ok(receipt) = serde_json::from_value::<ReadReceipt>(receipt.clone()) else {
        return Ok(false);
    };
    if receipt.content != pair.content {
        return Ok(false);
    }
    let binding = match team_directory::authorize(db, agent_id).await {
        Ok(binding) => binding,
        Err(InferenceError::Forbidden) => return Ok(false),
        Err(error) => return Err(error),
    };
    if binding != receipt.binding {
        return Ok(false);
    }
    directory_receipt_visible(db, &receipt.content).await
}

pub(super) async fn directory_receipt_visible(
    db: &mut Tx<'_>,
    receipt: &str,
) -> Result<bool, InferenceError> {
    current_list_visible(db, receipt, &BTreeSet::new()).await
}

// A team can disappear between List and Members. Only an authenticated
// TeamNotFound for that team in this same exchange allows the model to
// finish with a refresh instruction. Never carry the exception into history.
async fn current_list_visible(
    db: &mut Tx<'_>,
    receipt: &str,
    reported_missing: &BTreeSet<i64>,
) -> Result<bool, InferenceError> {
    let Ok(content) = serde_json::from_str::<Value>(receipt) else {
        return Ok(false);
    };
    let Some(mut ids): Option<Vec<i32>> = content["items"].as_array().and_then(|items| {
        items
            .iter()
            .map(|item| i32::try_from(item["id"].as_i64()?).ok())
            .collect()
    }) else {
        return Ok(false);
    };
    ids.retain(|id| !reported_missing.contains(&i64::from(*id)));
    if ids.is_empty() {
        return Ok(true);
    }
    let visible = crate::core::team::lock_active_groups(db, &ids)
        .await
        .map_err(|_| InferenceError::Storage)?;
    Ok(ids.len() == visible.len())
}

async fn admission(
    db: &mut Tx<'_>,
    encryption: &Encryption,
    claim: &DeepClaim,
) -> Result<(Value, Option<String>), InferenceError> {
    if claim.driver != DeepDriver::ClaudeEmbedded {
        return Err(InferenceError::Forbidden);
    }
    authorize_deep(db, claim, Some(encryption)).await?;
    sqlx::query_as(
        "SELECT inference_admission, encrypted_checkpoint FROM public.deep_submissions WHERE id = $1",
    )
    .bind(claim.submission_id)
    .fetch_one(&mut **db)
    .await
    .map_err(|_| InferenceError::Storage)
}

fn remaining(admission: &Value) -> Result<u64, InferenceError> {
    let limit = admission["tool_call_limit"]
        .as_u64()
        .filter(|limit| *limit != 0)
        .ok_or(InferenceError::Forbidden)?;
    let used = admission["tool_calls_used"]
        .as_u64()
        .ok_or(InferenceError::Forbidden)?;
    (used < limit)
        .then(|| used + 1)
        .ok_or(InferenceError::BudgetExhausted)
}

fn journal(
    stored: Option<&str>,
    encryption: &Encryption,
    claim: &DeepClaim,
) -> Result<EffectJournal, InferenceError> {
    journal_bound(
        stored,
        encryption,
        claim.driver,
        claim.session_id,
        claim.submission_id,
    )
}

fn journal_bound(
    stored: Option<&str>,
    encryption: &Encryption,
    driver: DeepDriver,
    session_id: Uuid,
    submission_id: Uuid,
) -> Result<EffectJournal, InferenceError> {
    let Some(stored) = stored else {
        return EffectJournal::new(submission_id).map_err(|_| InferenceError::Forbidden);
    };
    let checkpoint = Checkpoint::read_encrypted(
        stored,
        encryption,
        driver.code(),
        &submission_id.to_string(),
    )
    .map_err(|_| InferenceError::Forbidden)?;
    let mut payload = checkpoint.into_value();
    if payload["status"] != "running"
        || payload["data"]["deep_session"] != json!(session_id)
        || payload["data"].get("rust_pending_team_list").is_some()
        || !payload["data"]["rust_resume_lease"].is_null()
    {
        return Err(InferenceError::Forbidden);
    }
    EffectJournal::read(payload["data"]["rust_effect_journal"].take(), submission_id)
        .map_err(|_| InferenceError::Forbidden)
}

fn snapshot(
    journal: &EffectJournal,
    encryption: &Encryption,
    claim: &DeepClaim,
) -> Result<String, InferenceError> {
    snapshot_with_pending(journal, encryption, claim, None)
}

fn snapshot_with_pending(
    journal: &EffectJournal, encryption: &Encryption, claim: &DeepClaim,
    pending: Option<&native::Pending>,
) -> Result<String, InferenceError> {
    let native = serde_json::to_value(journal).map_err(|_| InferenceError::Storage)?;
    let effects: Vec<_> = native["effects"].as_array().ok_or(InferenceError::Storage)?.iter().map(|record| {
        // Python can see settled operations and refuses to replace this running
        // checkpoint with a fresh Claude session. Rust owns the detailed receipts.
        json!({
            "operation_id": record["operation_id"], "tool_call_id": record["tool_call_id"],
            "tool_name": record["tool_name"], "effect_policy": record["policy"], "status": record["status"],
        })
    }).collect();
    let mut checkpoint = json!({
        "driver_code": claim.driver.code(), "runtime_run_id": claim.submission_id, "status": "running",
        "data": {"format": "galaris.claude-effects/v1", "deep_session": claim.session_id,
            "effects": effects, "rust_effect_journal": native},
    });
    if let Some(wait) = pending {
        checkpoint["data"]["native_pending"] = json!(wait);
    }
    let plaintext = serde_json::to_string(&checkpoint).map_err(|_| InferenceError::Storage)?;
    if plaintext.len() > MAX_SNAPSHOT_BYTES {
        return Err(InferenceError::BudgetExhausted);
    }
    Ok(encryption.encrypt(&plaintext))
}
