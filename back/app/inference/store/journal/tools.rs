//! A tool proposal closes a billable model call, never the logical operation.
use crate::app::inference::work_calls::WorkCalls;
use crate::modules::Turns;
use super::*;
use crate::app::inference::work_calls::ToolWait;

impl InferenceStore {
    /// An approval wake-up resumes the provider that proposed the tool.
    /// Admission still verifies the latest predecessor and its full scope.
    pub(crate) async fn tool_turn_used_fallback(
        &self,
        lease: &Lease,
        turn: Uuid,
        secondary: i32,
    ) -> Result<bool, StoreError> {
        Ok(sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM llm_calls WHERE id=$1 AND inference_attempt_id=$2
             AND llm_id=$3 AND fallback_from_llm_id IS NOT NULL AND finish_reason='tool_calls')",
        )
        .bind(turn)
        .bind(lease.attempt_id)
        .bind(secondary)
        .fetch_one(&self.pool)
        .await?)
    }

    #[cfg(target_os = "linux")]
    pub(crate) async fn check_tool_lease_in(
        &self, tx: &mut Transaction<'_, Postgres>, lease: &Lease,
    ) -> Result<(), StoreError> {
        let (op, _) = verify_lease(tx, lease).await?;
        if op.status != InferenceState::Running || op.deadline_expired(database_now(tx).await?) {
            return Err(StoreError::Conflict("Tool proposal no longer authorized"));
        }
        Ok(())
    }
    /// Keep the same physical history, run and budget, but relinquish the
    /// inference lease. The domain scheduler owns the approval wake-up.
    pub(crate) async fn park_tool_in(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        lease: &Lease,
        request: Uuid,
    ) -> Result<(), StoreError> {
        self.park_work_in(tx, lease, ToolWait::Approval(request))
            .await
    }

    pub(crate) async fn park_children_in(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        lease: &Lease,
        child: Uuid,
    ) -> Result<(), StoreError> {
        self.park_work_in(tx, lease, ToolWait::Child(child)).await
    }

    pub(crate) async fn park_input_in(&self,tx:&mut Transaction<'_,Postgres>,lease:&Lease,id:Uuid)->Result<(),StoreError>{
       self.park_work_in(tx,lease,ToolWait::Input(id)).await
    }

    async fn park_work_in(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        lease: &Lease,
        wait: ToolWait,
    ) -> Result<(), StoreError> {
        let input=matches!(&wait,ToolWait::Input(_));
        let (request, child) = match wait {
            ToolWait::Input(id)=>(id,false),
            ToolWait::Approval(id) => (id, false),
            ToolWait::Child(id) => (id, true),
        };
        let (op, attempt) = verify_lease(tx, lease).await?;
        if op.status != InferenceState::Running || op.deadline_expired(database_now(tx).await?) {
            return Err(StoreError::LostLease);
        }
        // A stored rule can already have issued the permit for this exact
        // operation. Preserve the continuation and release the provider slot,
        // but do not manufacture a human wait or another Work attempt.
        let ready = matches!(wait, ToolWait::Approval(_))
            && sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT FROM public.service_action_authorizations
                 WHERE id=$1 AND context_key='work:' || $2 AND source='mcp' AND runtime='internal'
                   AND status='approved' AND decision_source='policy'
                   AND mode='enabled' AND policy_source='connection')",
            )
            .bind(request)
            .bind(op.authority["source_id"].as_str())
            .fetch_one(&mut **tx)
            .await?;
        if !ready
            && Turns::suspend_for_tool(
                tx,
                lease.inference_id,
                wait,
                &op.authority()?,
            )
            .await
            .map_err(|error| {
                StoreError::Admission(crate::app::inference::model_admission::AdmissionError::Inference(
                    error,
                ))
            })?
        {
            let mut result = partial_result(
                &op.request,
                if input{"Waiting for human input"}else if child {
                    "Waiting for delegated work"
                } else {
                    "Waiting for authorization"
                },
            );
            result["metadata"] = if input{json!({"waiting_for_input":true,"request":request})}else if child {
                json!({"waiting_for_children":true,"children":[request]})
            } else {
                json!({"waiting_for_authorization":true,"authorization_requests":[request]})
            };
            super::super::finish_attempt(tx, &op, &attempt, result, InferenceState::Paused).await?;
            sqlx::query("UPDATE llm_inference_attempts SET lease_token=NULL WHERE id=$1")
                .bind(attempt.id)
                .execute(&mut **tx)
                .await?;
            return Ok(());
        }
        if input||child {
            return Err(StoreError::LostLease);
        }
        self.queue_wait(tx, lease, request, ready).await
    }

    /// The approved effect and its encrypted continuation are already
    /// available. The process coordinator will wake this same generation.
    pub(crate) async fn park_process_in(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        lease: &Lease,
        child: Uuid,
    ) -> Result<(), StoreError> {
        let (op, _) = verify_lease(tx, lease).await?;
        if op.status != InferenceState::Running
            || op.authority["approval_batch"]["settled"] != true
            || op.authority["approval_batch"]["attempt"] != json!(lease.attempt_id)
        {
            return Err(StoreError::LostLease);
        }
        self.queue_wait(tx, lease, child, false).await
    }

    pub(crate) async fn park_question_in(
        &self, tx: &mut Transaction<'_,Postgres>, lease: &Lease, id: Uuid,
    ) -> Result<(), StoreError> {
        let (op, _) = verify_lease(tx, lease).await?;
        let batch = &op.authority["approval_batch"];
        let prepared = if op.authority["manual_driver"] == true {
            sqlx::query_scalar("SELECT EXISTS(SELECT FROM work_attempts a
                WHERE to_jsonb(a.id)=$1 AND a.data->'pending_question'=to_jsonb($2::uuid)
                AND a.data ? 'sdk_question' AND a.data#>'{native_text,inference_id}'=to_jsonb($3::uuid))")
                .bind(&op.authority["origin_claim"]["claim"]["attempt_id"]).bind(id).bind(lease.inference_id)
                .fetch_one(&mut **tx).await?
        } else {
            batch["question"] == json!(id) && batch["attempt"] == json!(lease.attempt_id) && batch["settled"] == false
        };
        if op.status != InferenceState::Running || !prepared {
            return Err(StoreError::LostLease);
        }
        self.queue_wait(tx, lease, id, false).await
    }

    async fn queue_wait(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        lease: &Lease,
        request: Uuid,
        ready: bool,
    ) -> Result<(), StoreError> {
        sqlx::query("UPDATE llm_inference_attempts SET status='queued',lease_token=NULL,lease_expires_at=NULL WHERE id=$1")
            .bind(lease.attempt_id).execute(&mut **tx).await?;
        sqlx::query(
            "UPDATE llm_inferences SET status='queued',revision=revision+1,
            authority=CASE WHEN $3 THEN authority-'parked_tool'
                ELSE authority||jsonb_build_object('parked_tool',$2::uuid) END WHERE id=$1",
        )
        .bind(lease.inference_id)
        .bind(request)
        .bind(ready)
        .execute(&mut **tx)
        .await?;
        super::super::record_control(tx, lease.inference_id).await?;
        notify_changed(tx, lease.inference_id).await?;
        Ok(())
    }

    pub(crate) async fn wake_tool_in(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        inference: Uuid,
        request: Uuid,
        pending: bool,
    ) -> Result<(), StoreError> {
        let changed = sqlx::query(
            "UPDATE llm_inferences SET authority=authority-'parked_tool',revision=revision+1
            WHERE id=$1 AND status='queued' AND authority->'parked_tool'=to_jsonb($2::uuid)
              AND (NOT $3 OR deadline_at<=clock_timestamp())",
        )
        .bind(inference)
        .bind(request)
        .bind(pending)
        .execute(&mut **tx)
        .await?;
        if changed.rows_affected() == 1 {
            super::super::record_control(tx, inference).await?;
            notify_changed(tx, inference).await?;
        }
        Ok(())
    }

    pub(crate) async fn finish_tool_turn_in(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        lease: &Lease,
        call: Uuid,
        result: &AIResult,
        mut accounting: CallAccounting,
    ) -> Result<(), StoreError> {
        let (operation, _) = verify_lease(tx, lease).await?;
        if !result.success
            || result.metadata.get("finish_reason") != Some(&json!("tool_calls"))
            || operation.status != InferenceState::Running
            || operation.deadline_expired(database_now(tx).await?)
        {
            return Err(StoreError::Conflict("Tool proposal no longer authorized"));
        }
        accounting.finish_reason = Some("tool_calls".into());
        let mut public = result.clone();
        public
            .messages
            .retain(|message| message.tool_arguments.is_none() && message.tool_result.is_none());
        finish_call_in(tx, Some(lease), call, &public, accounting, false).await?;
        // Freeze the wait and its paid turn together, before this proposal
        // transaction can expose the approval to a reviewer.
        let batch = &operation.authority["approval_batch"];
        if batch["settled"] == false && batch["turn"] == json!(call) {
            super::super::record_control(tx, lease.inference_id).await?;
        }
        Ok(())
    }

    pub(crate) async fn start_tool_turn_in(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        lease: &Lease,
        predecessor: Uuid,
        admission: &CallAdmission<'_>,
    ) -> Result<Uuid, StoreError> {
        let (operation, _) = verify_lease(tx, lease).await?;
        if operation.status != InferenceState::Running
            || operation.deadline_expired(database_now(tx).await?)
            || admission.codex.is_some_and(|proof| proof.work_source().is_none() && !proof.is_native_round())
            || admission.agent_id.is_none()
        {
            return Err(StoreError::Conflict("Invalid tool continuation"));
        }
        validate_admission(admission)?;
        consume_approval(tx, lease, &operation, predecessor).await?;
        if retry::physical_calls(tx, lease).await?.total == 0 {
            let previous:bool=sqlx::query_scalar("SELECT EXISTS(SELECT FROM public.llm_calls c
                JOIN public.work_attempts a ON a.work_id=c.work_id AND a.id=$3
                JOIN public.work_attempts p ON p.work_id=a.work_id AND p.status='WAITING_APPROVAL'
                     AND a.data->'native_retry_of'=to_jsonb(p.id)
                WHERE c.id=$1 AND c.agent_run_id=$2 AND c.work_id=$4 AND c.agent_id=$5 AND c.status='completed'
                  AND c.finish_reason='tool_calls' AND c.purpose='agent.exec' AND c.llm_id=$6
                  AND a.data->'native_approval_of'=to_jsonb(c.id))")
                .bind(predecessor).bind(admission.run_id).bind(admission.work_attempt_id).bind(admission.work_id)
                .bind(admission.agent_id).bind(admission.llm_id).fetch_one(&mut **tx).await?;
            if !previous {
                return Err(StoreError::Conflict("Missing approved predecessor"));
            }
            let mut request = operation.request.clone();
            request["tool_continuation_of"] = json!(predecessor);
            return admit_owned_call(tx, lease, &operation, &request, admission).await;
        }
        let prior =
            retry::retry_predecessor(tx, lease, predecessor, "tool_calls", admission).await?;
        retry::admit_retry(
            tx,
            lease,
            &operation,
            admission,
            prior,
            "tool_continuation_of",
            predecessor,
        )
        .await
    }
}

pub(super) async fn consume_approval(
    tx: &mut Transaction<'_, Postgres>,
    lease: &Lease,
    operation: &Operation,
    predecessor: Uuid,
) -> Result<(), StoreError> {
    // Consume a restored approval checkpoint in the same transaction as
    // admission of the next physical call. A rollback keeps it resumable.
    if operation.authority.get("approval_batch").is_some() {
        let consumed = sqlx::query("UPDATE llm_inferences SET authority=authority-'approval_batch'
            WHERE id=$1 AND authority#>'{approval_batch,turn}'=to_jsonb($2::uuid)
              AND authority#>'{approval_batch,settled}'='true'::jsonb")
            .bind(lease.inference_id).bind(predecessor).execute(&mut **tx).await?;
        if consumed.rows_affected() != 1 {
            return Err(StoreError::LostLease);
        }
    }
    Ok(())
}
