//! Claude SDK tools scoped to one Deep submission. The model receives only the
//! catalogue, never the binding, agent, account, operation ID or lease.
use super::*;
use crate::app::harness::contracts::InferenceRequest;
use crate::app::mcp::native::{
    Context, Definition, Outcome, ToolReceipt,
    console::work::{Grant, text},
    invoke_with_approval,
};

const DENIED: InferenceError = InferenceError::Forbidden;
const STORAGE: InferenceError = InferenceError::Storage;

pub(crate) struct DeepTools {
    pool: PgPool,
    cancellation: CancellationToken,
    key: Arc<Encryption>,
    claim: DeepClaim,
    context: Context,
    pub(crate) grant: Grant,
    pub(crate) entries: Vec<Definition>,
}

impl DeepTools {
    pub(crate) async fn open(
        tx: &mut Tx<'_>,
        pool: &PgPool,
        key: &Arc<Encryption>,
        claim: &DeepClaim,
        cancellation: CancellationToken,
    ) -> Result<Option<Self>, InferenceError> {
        if claim.request_limit.unwrap_or_default() < 2 {
            return Ok(None);
        }
        let scope = authorize_deep(tx, claim, Some(key)).await?;
        let Some(requester) = scope.requester_user_id else {
            return Ok(None);
        };
        if scope.has_checkout()
            || !super::super::inference::owns_directory_room(
                tx,
                scope.room_id,
                claim.agent_id,
                requester,
            )
            .await?
        {
            return Ok(None);
        }
        let (budget, checkpoint) = admission(tx, key, claim).await?;
        if remaining(&budget).is_err() || checkpoint.is_some() {
            return Ok(None);
        }
        let context = Context::Deep {
            claim: claim.clone(),
            requester,
            key: Some(key.as_ref().clone()),
        };
        let (grant, entries) = Box::pin(Grant::resolve(tx, &context, key)).await?;
        if entries
            .iter()
            .all(|d| DirectoryRead::from_name(&d.name).is_some())
        {
            return Ok(None);
        }
        Ok(Some(Self {
            pool: pool.clone(),
            key: key.clone(),
            claim: claim.clone(),
            context,
            grant,
            entries,
            cancellation,
        }))
    }

    pub(crate) fn permits(&self, request: &InferenceRequest) -> bool {
        self.claim.permits(request)
    }
    pub(crate) fn request_limit(&self) -> u32 {
        self.claim.request_limit.unwrap_or(1)
    }

    pub(crate) async fn execute(
        &self,
        id: &str,
        name: &str,
        arguments: Map<String, Value>,
    ) -> Result<(String, bool), InferenceError> {
        if !valid_call_id(id) {
            return Err(DENIED);
        }
        let mut tx = self.pool.begin().await.map_err(|_| STORAGE)?;
        let turn = self.claim.submission_id;
        sqlx::query(
            "SELECT pg_advisory_xact_lock(hashtextextended('galaris-deep-effects:' || $1, 0))",
        )
        .bind(turn.to_string())
        .execute(&mut *tx)
        .await
        .map_err(|_| STORAGE)?;
        let needs_approval = self
            .entries
            .iter()
            .find(|entry| entry.name == name)
            .ok_or(DENIED)?
            .for_call(&arguments)
            .binding
            .requires_approval();
        if needs_approval {
            approval::lock_approval_owner(&mut tx, self.claim.agent_id).await?;
        }
        let (mut budget, stored) = admission(&mut tx, &self.key, &self.claim).await?;
        let mut log = journal(stored.as_deref(), &self.key, &self.claim)?;
        if log.operation_id(turn, id).is_some() {
            return Err(DENIED);
        }
        let entries = Box::pin(self.grant.recheck(&mut tx, &self.context, &self.key)).await?;
        let entry = &entries.iter().find(|d| d.name == name).ok_or(DENIED)?.for_call(&arguments);
        let call = EffectCall {
            turn_id: turn,
            operation_id: Uuid::new_v4(),
            tool_call_id: id.into(),
            tool_name: name.into(),
            arguments,
            policy: entry.policy,
        };
        accounting::require_pending(&mut tx, &self.key, &call).await?;
        let mut attachment = None;
        let mut remote = None;
        use crate::app::mcp::native::{file_read_plan, READ_UNAVAILABLE};
        if let Some(plan) = Box::pin(file_read_plan(&mut tx, &self.context, &entry.binding, &call, &self.key)).await? {
            remaining(&budget)?;
            tx.commit().await.map_err(|_| STORAGE)?;
            let result = tokio::select! {
                biased;
                _ = self.cancellation.cancelled() => return Err(InferenceError::Cancelled),
                result = Box::pin(plan.execute()) => result,
            };
            tx = self.pool.begin().await.map_err(|_| STORAGE)?;
            sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('galaris-deep-effects:' || $1, 0))")
                .bind(turn.to_string()).execute(&mut *tx).await.map_err(|_| STORAGE)?;
            let (fresh_budget, fresh_log) = admission(&mut tx, &self.key, &self.claim).await?;
            if fresh_budget != budget || fresh_log != stored { return Err(DENIED); }
            accounting::require_pending(&mut tx, &self.key, &call).await?;
            Box::pin(self.grant.recheck(&mut tx, &self.context, &self.key)).await?;
            let fresh = Box::pin(file_read_plan(&mut tx, &self.context, &entry.binding, &call, &self.key)).await?
                .ok_or(DENIED)?;
            if fresh.signature != plan.signature { return Err(DENIED); }
            attachment = Some(plan.signature);
            remote = Some(match result {
                Ok(value) => (Value::String(value.to_string()), false),
                Err(InferenceError::Forbidden | InferenceError::InvalidRequest(_)) =>
                    (Value::String(READ_UNAVAILABLE.into()), true),
                Err(error) => return Err(error),
            });
        }
        budget["tool_calls_used"] = json!(remaining(&budget)?);
        log.prepare(call.clone()).map_err(|_| DENIED)?;
        let (mut tx, content, rejected, approval) = if let Some((value, rejected)) = remote {
            log.start(&call).map_err(|_| DENIED)?;
            (tx, value, rejected, None)
        } else if entry.offered_without_approval(name) {
            log.start(&call).map_err(|_| DENIED)?;
            match Box::pin(invoke_with_approval(
                &mut tx,
                &self.context,
                &entry.binding,
                &call,
                &self.key,
            ))
            .await?
            {
                Outcome::Completed(value) => (tx, value, false, None),
                Outcome::Rejected(value) => (tx, value, true, None),
                Outcome::ApprovalRequired(_) => return Err(DENIED),
            }
        } else {
            Box::pin(self.service(tx, entry, &call, &budget, &mut log)).await?
        };
        let receipt = ToolReceipt {
            call: call.clone(),
            content,
            rejected,
            binding: entry.binding.clone(),
            approval,
            catalogue_change: None,
            attachment,
            memory_query: None,
        };
        let rendered = text(&receipt, &entries);
        let value = json!({"native":receipt});
        if rejected && approval.is_some() {
            log.reject_before_dispatch(&call, approval, value)
                .map_err(|_| DENIED)?;
        } else {
            log.complete(&call, Receipt::Returned(value))
                .map_err(|_| STORAGE)?;
        }
        let checkpoint = snapshot(&log, &self.key, &self.claim)?;
        self.save(&mut tx, &budget, &checkpoint).await?;
        accounting::complete(&mut tx, &self.key, &call, !rejected).await?;
        tx.commit().await.map_err(|_| STORAGE)?;
        Ok((rendered, rejected))
    }

    async fn save(
        &self,
        tx: &mut Tx<'_>,
        budget: &Value,
        checkpoint: &str,
    ) -> Result<(), InferenceError> {
        let saved = sqlx::query("UPDATE public.deep_submissions SET inference_admission=$1, encrypted_checkpoint=$2
            WHERE id=$3 AND lease_token=$4 AND state='running' AND NOT stop_requested AND lease_until>clock_timestamp()")
            .bind(budget).bind(checkpoint).bind(self.claim.submission_id).bind(self.claim.lease_token)
            .execute(&mut **tx).await.map_err(|_| STORAGE)?;
        (saved.rows_affected() == 1).then_some(()).ok_or(DENIED)
    }
}

pub(crate) async fn receipts(
    tx: &mut Tx<'_>,
    key: &Encryption,
    claim: &DeepClaim,
    context: &Context,
) -> Result<Vec<ToolReceipt>, InferenceError> {
    let (budget, stored) = admission(tx, key, claim).await?;
    let log = journal(stored.as_deref(), key, claim)?;
    if budget["tool_calls_used"].as_u64() != Some(log.calls().len() as u64) {
        return Err(DENIED);
    }
    let mut verified = Vec::new();
    let mut lists = Vec::new();
    let mut observations = Vec::new();
    let mut reported_missing = BTreeSet::new();
    for call in log.calls() {
        let Recovery::ReuseReceipt { receipt, .. } = log.recovery(call).map_err(|_| DENIED)? else {
            return Err(DENIED);
        };
        let item: ToolReceipt =
            serde_json::from_value(receipt["native"].clone()).map_err(|_| DENIED)?;
        if &item.call != call || call.turn_id != claim.submission_id {
            return Err(DENIED);
        }
        if item.binding.requires_approval() {
            let (requester, room) = owner(tx, key, claim).await?;
            if let Some(id) = item.approval {
                let proposal = deep_service_proposal(claim, requester, room, &item.binding, call)?;
                if item.rejected {
                    if item.content != DECLINED
                        || approval::inspect(tx, key, &proposal, id).await?.status
                            != ApprovalStatus::Closed
                    {
                        return Err(DENIED);
                    }
                } else {
                    Box::pin(approval::verify_completed(
                        tx,
                        key,
                        &proposal,
                        id,
                        &item.content,
                    ))
                    .await?;
                }
            } else if !item.rejected || (item.content != INVALID && item.content != DECLINED) {
                return Err(DENIED);
            }
        } else if call.tool_name == DirectoryRead::List.name() && !item.rejected {
            // Validate the sealed page just as in the directory-only SDK. A
            // subsequent member lookup may have established that a team vanished.
            Box::pin(crate::app::mcp::native::verify(
                tx,
                context,
                &item.binding,
                call,
            ))
            .await?;
            lists.push(verified.len());
        } else if matches!(call.tool_name.as_str(), "file_read" | "file_info" | "file_list" | "file_search") {
            observations.push(verified.len());
        } else {
            Box::pin(item.verify(tx, context, key)).await?;
            if call.tool_name == DirectoryRead::Members.name()
                && item.rejected
                && item.content == team_directory::TEAM_NOT_FOUND_MESSAGE
            {
                reported_missing.extend(call.arguments.get("team_id").and_then(Value::as_i64));
            }
        }
        verified.push(item);
    }
    for index in observations {
        Box::pin(verified[index].verify_before(tx, context, key, &verified[index+1..])).await?;
    }
    for index in lists {
        if !current_list_visible(
            tx,
            verified[index].content.as_str().ok_or(DENIED)?,
            &reported_missing,
        )
        .await?
        {
            return Err(DENIED);
        }
    }
    Ok(verified)
}

use crate::app::mcp::native::{Binding, deep_service_proposal};
use team_directory::approval::{self, ApprovalOutcome, ApprovalStatus, DirectoryApprovalProposal};
use tokio_util::sync::CancellationToken;

#[derive(Serialize, Deserialize)]
pub(super) struct Pending {
    claim: DeepClaim,
    binding: Binding,
    request: Uuid,
}

async fn owner(
    tx: &mut Tx<'_>,
    key: &Encryption,
    claim: &DeepClaim,
) -> Result<(i32, Uuid), InferenceError> {
    let scope = authorize_deep(tx, claim, Some(key)).await?;
    let requester = scope.requester_user_id.ok_or(DENIED)?;
    if scope.has_checkout()
        || !super::super::inference::owns_directory_room(
            tx,
            scope.room_id,
            claim.agent_id,
            requester,
        )
        .await?
    {
        return Err(DENIED);
    }
    Ok((requester, scope.room_id))
}

/// A human decision must match the pending, sealed call in this exact live SDK session.
pub(crate) async fn recover(
    tx: &mut Tx<'_>,
    key: &Encryption,
    session: Uuid,
    submission: Uuid,
    request: Uuid,
) -> Result<DirectoryApprovalProposal, InferenceError> {
    let sealed: String = sqlx::query_scalar(
        "SELECT encrypted_checkpoint FROM deep_submissions WHERE id=$1 AND session_id=$2
         AND state='running' AND NOT stop_requested AND lease_until>clock_timestamp()
         AND encrypted_checkpoint IS NOT NULL FOR SHARE",
    )
    .bind(submission)
    .bind(session)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|_| STORAGE)?
    .ok_or(DENIED)?;
    let checkpoint = Checkpoint::read_encrypted(
        &sealed,
        key,
        DeepDriver::ClaudeEmbedded.code(),
        &submission.to_string(),
    )
    .map_err(|_| DENIED)?;
    let pending: Pending =
        serde_json::from_value(checkpoint.into_value()["data"]["native_pending"].take())
            .map_err(|_| DENIED)?;
    let claim = &pending.claim;
    if claim.submission_id != submission
        || claim.session_id != session
        || pending.request != request
    {
        return Err(DENIED);
    }
    let (requester, room) = owner(tx, key, claim).await?;
    let log = journal(Some(&sealed), key, claim)?;
    let call = log.calls().last().ok_or(DENIED)?;
    if log.authorization_request(call).map_err(|_| DENIED)? != Some(request) {
        return Err(DENIED);
    }
    deep_service_proposal(claim, requester, room, &pending.binding, call)
}

const DECLINED: &str = "The action was declined or expired. Do not retry it.";
const INVALID: &str = "Check the required parameters and permissions. Use only a current authorized target and do not repeat the same arguments.";

impl DeepTools {
    async fn service(
        &self,
        mut tx: Tx<'static>,
        entry: &Definition,
        call: &EffectCall,
        budget: &Value,
        log: &mut EffectJournal,
    ) -> Result<(Tx<'static>, Value, bool, Option<Uuid>), InferenceError> {
        let key = self.key.as_ref();
        let (requester, room) = owner(&mut tx, key, &self.claim).await?;
        let reservation =
            match deep_service_proposal(&self.claim, requester, room, &entry.binding, call) {
                Ok(proposal) if !crate::app::mcp::native::is_service_change(&call.tool_name) => {
                    match Box::pin(approval::reserve(&mut tx, key, &proposal)).await {
                        Ok(value) => Some(value),
                        Err(InferenceError::InvalidRequest(_)) => None,
                        Err(error) => return Err(error),
                    }
                }
                Ok(proposal) => {
                    Box::pin(approval::reserve_work_service(&mut tx, key, &proposal)).await?
                }
                Err(InferenceError::InvalidRequest(_)) => None,
                Err(error) => return Err(error),
            };
        let Some(request) = reservation else {
            log.start(call).map_err(|_| DENIED)?;
            return Ok((tx, json!(INVALID), true, None));
        };
        if request.status == ApprovalStatus::Closed {
            log.start(call).map_err(|_| DENIED)?;
            return Ok((tx, json!(DECLINED), true, None));
        }
        let wait = Pending {
            claim: self.claim.clone(),
            binding: entry.binding.clone(),
            request: request.id,
        };
        log.defer_authorization(call, request.id)
            .map_err(|_| DENIED)?;
        let sealed = snapshot_with_pending(log, key, &self.claim, Some(&wait))?;
        self.save(&mut tx, budget, &sealed).await?;
        tx.commit().await.map_err(|_| STORAGE)?;
        // The SDK waits without a database transaction or a provider slot.
        let mut decisions = crate::app::signals::APPROVAL.clock(std::time::Duration::from_secs(1));
        loop {
            tokio::select! {
                _ = self.cancellation.cancelled() => return Err(InferenceError::Cancelled),
                _ = decisions.tick() => {}
            }
            let mut tx = self.pool.begin().await.map_err(|_| STORAGE)?;
            if request.status == ApprovalStatus::Pending
                && approval::deep_pending(
                    &mut tx,
                    request.id,
                    self.claim.session_id,
                    self.claim.submission_id,
                )
                .await?
            {
                tx.commit().await.map_err(|_| STORAGE)?;
                decisions.after(std::time::Duration::from_secs(1));
                continue;
            }
            approval::lock_approval_owner(&mut tx, self.claim.agent_id).await?;
            let proposal = Box::pin(recover(
                &mut tx,
                key,
                self.claim.session_id,
                self.claim.submission_id,
                request.id,
            ))
            .await?;
            match Box::pin(approval::inspect(&mut tx, key, &proposal, request.id))
                .await?
                .status
            {
                ApprovalStatus::Pending => {
                    tx.commit().await.map_err(|_| STORAGE)?;
                    decisions.after(std::time::Duration::from_secs(1));
                }
                ApprovalStatus::Closed => {
                    return Ok((tx, json!(DECLINED), true, Some(request.id)));
                }
                status => {
                    log.approve(call, request.id).map_err(|_| DENIED)?;
                    log.start(call).map_err(|_| DENIED)?;
                    if status == ApprovalStatus::Approved && proposal.dispatch() {
                        let job = Box::pin(approval::dispatch::start(
                            &mut tx,
                            key,
                            proposal.clone(),
                            request.id,
                        ))
                        .await?;
                        tx.commit().await.map_err(|_| STORAGE)?;
                        Box::pin(job.execute(&self.pool, key, self.cancellation.clone())).await?;
                        tx = self.pool.begin().await.map_err(|_| STORAGE)?;
                        Box::pin(recover(
                            &mut tx,
                            key,
                            self.claim.session_id,
                            self.claim.submission_id,
                            request.id,
                        ))
                        .await?;
                    }
                    let ApprovalOutcome::Completed(data) =
                        Box::pin(approval::complete(&mut tx, key, &proposal, request.id)).await?
                    else {
                        return Err(DENIED);
                    };
                    return Ok((tx, Value::String(data), false, Some(request.id)));
                }
            }
        }
    }
}
