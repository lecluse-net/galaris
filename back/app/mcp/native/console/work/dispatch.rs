//! The SDK waits for an MCP response while the owning Work keeps its lease.
//! Neither SSH nor human decisions hold an open transaction or provider slot.
use super::*;
use std::time::Duration;

impl WorkTools {
    pub(crate) async fn execute(
        &self,
        tool: WorkTool,
        id: String,
        input: Map<String, Value>,
    ) -> Result<(String, bool), InferenceError> {
        tokio::select! {
            biased;
            _ = self.cancellation.cancelled() => Err(InferenceError::Cancelled),
            result = Box::pin(self.dispatch(tool,id,input)) => result,
        }
    }

    async fn dispatch(
        &self,
        tool: WorkTool,
        id: String,
        input: Map<String, Value>,
    ) -> Result<(String, bool), InferenceError> {
        if !self.entries.iter().any(|entry| entry.name == tool.name()) {
            return Err(DENIED);
        }
        let context = Context::Work {
            claim: self.claim.clone(),
            lease_token: self.lease,
        };
        let key = self.key.as_ref();
        let mut tx = self.pool.begin().await.map_err(|_| STORAGE)?;
        let entries = self.grant.recheck(&mut tx, &context, key).await?;
        let inference_id = self.live_inference(&mut tx).await?;
        let mut receipts = verified(&mut tx, &context, key).await?;
        if receipts.len() >= self.grant.limit as usize {
            return Err(InferenceError::BudgetExhausted);
        }
        if receipts
            .iter()
            .any(|receipt| receipt.call.tool_call_id == id)
        {
            return Err(DENIED);
        }
        let definition = entries
            .iter()
            .find(|entry| entry.name == tool.name())
            .ok_or(DENIED)?;
        let call = self.physical_call(&mut tx, id, definition, input).await?;
        let mut binding = definition.for_call(&call.arguments).binding;
        binding.bind_contact_account(&mut tx, &call).await?;
        Box::pin(crate::app::mcp::native::probe::bind_mcp(
            &mut tx, &context, Some(key), &mut binding, &call,
        )).await?;
        let mut approval_id = None;
        let mut reviewed = None;
        if binding.ask && (is_peer(&call) || call.tool_name == caps::WORK_RUN.name) {
            return Err(DENIED);
        }
        let mut refused = None;
        if matches!(call.tool_name.as_str(), "mail_process" | "mail_reply" | "mail_forward"
            | "mail_send" | "mail_set_flags" | "mail_move" | "mail_trash")
            && let MailDispatch::Rejected(outcome) =
                Box::pin(prepare_mail_processing(&mut tx, &context, &mut binding, &call, key)).await?
        {
            refused = Some(outcome);
        }
        if refused.is_none() && !binding.ask && !browser::needs_observation(&binding) {
            let previous = receipts.len();
            let operation = call.operation_id;
            Box::pin(crate::app::mcp::execution_port::execute_work_tool(
                &self.pool, tx, context.clone(), &self.parent, &self.request, key, &self.cancellation,
                call, binding, receipts,
            )).await?;
            // Release only the committed receipt for this exact callback.
            tx = self.pool.begin().await.map_err(|_| STORAGE)?;
            self.grant.recheck(&mut tx, &context, key).await?;
            if self.live_inference(&mut tx).await? != inference_id {
                return Err(DENIED);
            }
            let verified = verified(&mut tx, &context, key).await?;
            let receipt = verified.last().ok_or(DENIED)?;
            if verified.len() != previous + 1 || receipt.call.operation_id != operation {
                return Err(DENIED);
            }
            tx.commit().await.map_err(|_| STORAGE)?;
            return Ok((result_reference(key, receipt), receipt.rejected));
        }
        let mut copy = None;
        if crate::app::mcp::native::probe::overwrite(&call, &binding) {
            let proposal = Box::pin(crate::app::mcp::native::approval::proposal(
                &mut tx, &context, &binding, &call,
            )).await?;
            let plan = Box::pin(proposal.copy_plan(&mut tx, key)).await?;
            tx.commit().await.map_err(|_| STORAGE)?;
            copy = Some(Box::pin(plan.observe_copy()).await?);
            tx = self.pool.begin().await.map_err(|_| STORAGE)?;
            self.grant.recheck(&mut tx, &context, key).await?;
            if self.live_inference(&mut tx).await? != inference_id {
                return Err(DENIED);
            }
        }
        let mut observed_browser = None;
        if browser::needs_observation(&binding) {
            let plan = Box::pin(browser::observation_plan(&mut tx, &context, &binding, &call)).await?;
            let signature = plan.signature();
            tx.commit().await.map_err(|_| STORAGE)?;
            let result = Box::pin(plan.observe()).await?;
            tx = self.pool.begin().await.map_err(|_| STORAGE)?;
            self.grant.recheck(&mut tx, &context, key).await?;
            let fresh = Box::pin(browser::observation_plan(&mut tx, &context, &binding, &call)).await?;
            if fresh.signature() != signature {
                return Err(DENIED);
            }
            if let Some(snapshot) = result {
                browser::bind_observation(&mut binding, &snapshot)?;
                observed_browser = Some(plan);
            } else {
                refused = Some(Outcome::Rejected(plan.missing_session()));
            }
        }
        let outcome = if let Some(refusal) = refused {
            refusal
        } else if command(&binding.name) && let Err(error) = validate(&binding, &call, &receipts) {
            if !matches!(error, InferenceError::InvalidRequest(_)) {
                return Err(error);
            }
            rejected()
        } else {
            let outcome = Box::pin(crate::app::mcp::native::invoke_observed(
                &mut tx, &context, &binding, &call, key, copy,
            ))
            .await?;
            if let Outcome::ApprovalRequired(request_id) = outcome {
                let held = WaitingTool {
                    claim: self.claim.clone(),
                    lease_token: self.lease,
                    inference_id,
                    request_id,
                    requester: authorize_work(&mut tx, &self.claim).await?.requester_user_id.ok_or(DENIED)?,
                    binding: binding.clone(),
                    call: call.clone(),
                    continuation: json!({"version":1,"driver":"claude_embedded","attempt":self.attempt}),
                };
                checkpoint::save_wait(&mut tx, &held, key).await?;
                tx.commit().await.map_err(|_| STORAGE)?;
                if let Some(plan) = observed_browser {
                    browser::keep_pending(&self.pool, &plan, request_id);
                }
                approval_id = Some(request_id);
                reviewed = Some(Box::pin(self.wait(&context, &held, &entries)).await?);
                tx = self.pool.begin().await.map_err(|_| STORAGE)?;
                Box::pin(resume(&mut tx, &context, &binding, &call, request_id, key)).await?
            } else {
                outcome
            }
        };
        let (content, rejected, observed_references) = match outcome {
            Outcome::Completed(value) => (value, false, None),
            Outcome::Observed(value, references) => (value, false, Some(references)),
            Outcome::Rejected(value) => (value, true, None),
            Outcome::WaitingForInput(_) | Outcome::ApprovalRequired(_) => return Err(DENIED),
        };
        let catalogue_change = if let Some((expected, change)) = reviewed {
            // A provider may have run outside the transaction after the decision.
            if Grant::resolve(&mut tx, &context, key).await?.0 != expected {
                return Err(DENIED);
            }
            change
        } else {
            self.grant.recheck(&mut tx, &context, key).await?;
            None
        };
        if self.live_inference(&mut tx).await? != inference_id {
            return Err(DENIED);
        }
        receipts.push(ToolReceipt {
            call,
            binding,
            content,
            rejected,
            approval: approval_id,
            catalogue_change,
            observed_references,
            memory_query: None,
            attachment: None,
        });
        let last = receipts.last().ok_or(DENIED)?;
        Box::pin(crate::app::mcp::execution_port::complete_work_tool(&mut tx, &self.claim, last)).await?;
        let reply = result_reference(key, last);
        for receipt in receipts.iter() {
            Box::pin(receipt.verify(&mut tx, &context, key)).await?;
        }
        checkpoint::save_tools(&mut tx, &self.claim, self.lease, &receipts, key, |_| {
            Ok(None)
        })
        .await?;
        tx.commit().await.map_err(|_| STORAGE)?;
        Ok((reply, rejected))
    }

    async fn wait(
        &self,
        context: &Context,
        held: &WaitingTool,
        entries: &[Definition],
    ) -> Result<(Grant, Option<CatalogueChange>), InferenceError> {
        let key = self.key.as_ref();
        // Subscribe before the first read so an answer racing with commit
        // cannot be lost. The outer select also interrupts us on cancellation.
        let mut decisions = crate::app::signals::APPROVAL.clock(Duration::from_secs(1));
        loop {
            decisions.tick().await;
            let mut tx = self.pool.begin().await.map_err(|_| STORAGE)?;
            if let Some(action) = crate::app::mcp::native::approval::pending_action(
                &mut tx, held.request_id,
            ).await? {
                tx.commit().await.map_err(|_| STORAGE)?;
                // Older writers and independent permission changes may not
                // publish an approval event. The request deadline wins if nearer.
                decisions.after(Duration::from_secs(10));
                if let Some(at) = action.expires_at {
                    decisions.after((at - chrono::Utc::now()).to_std().unwrap_or_default());
                }
                continue;
            }
            let reviewed = self
                .grant
                .after_decision(&mut tx, context, key, entries, held)
                .await?;
            self.live_inference(&mut tx).await?;
            let job = Box::pin(prepare_dispatch(
                &mut tx,
                context,
                &held.binding,
                &held.call,
                held.request_id,
                key,
            ))
            .await?;
            tx.commit().await.map_err(|_| STORAGE)?;
            if let Some(job) = job {
                Box::pin(job.execute(&self.pool, key, self.cancellation.clone())).await?;
            }
            return Ok(reviewed);
        }
    }
}
