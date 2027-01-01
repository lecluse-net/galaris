//! Release provider capacity and all database locks during a human decision.
use super::*;
use native::conversation_approval::{self as approval};

impl PendingBatch {
    pub(crate) async fn run(
        self: Box<Self>,
        store: &InferenceStore,
        pool: &PgPool,
        key: Option<&Encryption>,
        parent: &Claim,
        request: &InferenceRequest,
        shutdown: &CancellationToken,
    ) -> Result<Box<Chain>, InferenceError> {
        if self.human_reply {
            return Box::pin(self.await_answer(store,pool,key,parent,request,shutdown)).await;
        }
        let pending: Vec<_> = self
            .batch
            .queued
            .iter()
            .filter(|(_, binding)| approval::required(&self.turn.context, binding))
            .map(|(call, _)| call.operation_id)
            .collect();
        if pending.is_empty() {
            return self
                .search(store, pool, key, parent, request, shutdown)
                .await;
        }
        let key = key.ok_or(InferenceError::Forbidden)?;
        let mut clock = tokio::time::interval(WORKER_INTERVAL);
        clock.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut decisions = crate::app::signals::APPROVAL.clock(std::time::Duration::from_secs(1));
        let mut changes = crate::app::inference::store::Changes::new(parent.lease.inference_id);
        let (mut tx, checkpoint) = loop {
            tokio::select! {
                biased;
                _=shutdown.cancelled()=>return Err(InferenceError::Cancelled),
                _=clock.tick()=>{
                    let control=store.heartbeat(&parent.lease).await.map_err(|_|InferenceError::Storage)?;
                    if control!=ExecutionControl::Running{return Err(control_failure(control))}
                    check_origin(pool,Some(key),parent,request).await?;
                    continue;
                }
                _=changes.changed()=>{
                    clock.reset_immediately();
                    decisions.after(std::time::Duration::ZERO);
                    continue;
                }
                _=decisions.tick()=>{
                    decisions.after(std::time::Duration::from_secs(10));
                    let waiting:bool=sqlx::query_scalar("SELECT EXISTS(SELECT FROM service_action_authorizations
                        WHERE id=ANY($1) AND status='pending' AND expires_at>clock_timestamp())
                        OR EXISTS(SELECT FROM llm_inferences
                                  WHERE id=$2 AND authority#>'{approval_batch,paused}'='true'::jsonb)")
                        .bind(&pending).bind(parent.lease.inference_id).fetch_one(pool).await.map_err(|_|InferenceError::Storage)?;
                    if waiting {continue}
                }
            }
            let mut tx = pool.begin().await.map_err(|_| InferenceError::Storage)?;
            self.check(&mut tx, parent, request, key).await?;
            let checkpoint = approval_checkpoint::locked(&mut tx, parent).await?;
            if checkpoint
                .as_ref()
                .is_some_and(|marker| marker["paused"] == true)
            {
                tx.rollback().await.map_err(|_| InferenceError::Storage)?;
                continue;
            }
            break (tx, checkpoint);
        };
        if parent.request.get("run_file").is_some()
            && !matches!(self.turn.context, Context::Deep { .. })
            && checkpoint.is_none()
        {
            return Err(InferenceError::Forbidden);
        }
        if let Some(marker) = &checkpoint
            && (marker["settled"] != false
                || marker["attempt"] != json!(parent.lease.attempt_id)
                || marker["waits"] != json!(pending)
                || self
                    .batch
                    .queued
                    .iter()
                    .any(|(call, _)| marker["turn"] != json!(call.turn_id)))
        {
            return Err(InferenceError::Forbidden);
        }
        crate::app::services::authorization_read::expire_operations(&mut tx, &pending)
            .await
            .map_err(|_| InferenceError::Storage)?;
        let Self {
            human_reply: _,
            turn,
            chain,
            mut batch,
        } = *self;
        if let Some((call, binding)) = batch.queued.front()
            && matches!(call.tool_name.as_str(), "process_prepare" | "process_respond")
            && approval::authorized(&mut tx, &turn.context, key, binding, call).await?
            && Box::pin(process::needs_assessment(&mut tx,&turn.context,binding,call)).await?
        {
            if batch.queued.len() != 1 {
                return Err(InferenceError::Forbidden);
            }
            let (call, binding) = batch.queued.pop_front().ok_or(InferenceError::Forbidden)?;
            let Progress::Process(child) = Box::pin(process::prepare(
                &mut tx,
                store,
                parent.lease.inference_id,
                &turn,
                chain,
                call,
                binding,
                key,
            ))
            .await?
            else {
                return Err(InferenceError::Forbidden);
            };
            if checkpoint.is_some() {
                // The nested process now owns continuation and recovery.
                sqlx::query(
                    "UPDATE llm_inferences SET authority=authority-'approval_batch',
                    revision=revision+1 WHERE id=$1",
                )
                .bind(parent.lease.inference_id)
                .execute(&mut *tx)
                .await
                .map_err(|_| InferenceError::Storage)?;
                crate::app::inference::store::record_control(&mut tx, parent.lease.inference_id)
                    .await
                    .map_err(|_| InferenceError::Storage)?;
            }
            approval_checkpoint::locked(&mut tx, parent).await?;
            tx.commit().await.map_err(|_| InferenceError::Storage)?;
            return Box::pin(child.run(store, pool, Some(key), parent, shutdown)).await;
        }
        let first = batch.first;
        let Progress::Continue(next) =
            Box::pin(turn.dispatch(&mut tx, parent.lease.inference_id, key, chain, batch, None)).await?
        else {
            return Err(InferenceError::Forbidden);
        };
        if let Some(marker) = checkpoint {
            let id = serde_json::from_value(marker["turn"].clone())
                .map_err(|_| InferenceError::Forbidden)?;
            turn.save_batch(
                &mut tx,
                parent.lease.inference_id,
                parent.lease.attempt_id,
                id,
                key,
                &next,
                &Batch {
                    first,
                    queued: Default::default(),
                },
            )
            .await?;
        }
        approval_checkpoint::locked(&mut tx, parent).await?;
        tx.commit().await.map_err(|_| InferenceError::Storage)?;
        Ok(Box::new(next))
    }
}
