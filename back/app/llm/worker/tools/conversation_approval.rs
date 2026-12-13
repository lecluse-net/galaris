//! Release provider capacity and all database locks during a human decision.
use super::*;
use native::conversation_approval::{self as approval};

impl PendingBatch {
    pub(in crate::app::llm::worker) async fn run(
        self: Box<Self>,
        store: &InferenceStore,
        pool: &PgPool,
        key: Option<&Encryption>,
        parent: &Claim,
        request: &InferenceRequest,
        shutdown: &CancellationToken,
    ) -> Result<Box<Chain>, InferenceError> {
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
        let mut decisions = tokio::time::interval(std::time::Duration::from_secs(1));
        loop {
            tokio::select! {
                biased;
                _=shutdown.cancelled()=>return Err(InferenceError::Cancelled),
                _=clock.tick()=>{
                    let control=store.heartbeat(&parent.lease).await.map_err(|_|InferenceError::Storage)?;
                    if control!=ExecutionControl::Running{return Err(control_failure(control))}
                    check_origin(pool,Some(key),parent,request).await?;
                }
                _=decisions.tick()=>{
                    let waiting:bool=sqlx::query_scalar("SELECT EXISTS(SELECT FROM service_action_authorizations
                        WHERE id=ANY($1) AND status='pending' AND expires_at>clock_timestamp())")
                        .bind(&pending).fetch_one(pool).await.map_err(|_|InferenceError::Storage)?;
                    if !waiting {break}
                }
            }
        }
        let mut tx = pool.begin().await.map_err(|_| InferenceError::Storage)?;
        self.check(&mut tx, parent, request, key).await?;
        sqlx::query("UPDATE service_action_authorizations SET status='expired',notification_due_at=NULL,
            finished_at=clock_timestamp() WHERE id=ANY($1) AND status IN ('pending','approved') AND expires_at<=clock_timestamp()")
            .bind(&pending).execute(&mut *tx).await.map_err(|_|InferenceError::Storage)?;
        let Self {
            turn,
            chain,
            mut batch,
        } = *self;
        if let Some((call, binding)) = batch.queued.front()
            && call.tool_name == "process_prepare"
            && approval::authorized(&mut tx, &turn.context, key, binding, call).await?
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
            ))
            .await?
            else {
                return Err(InferenceError::Forbidden);
            };
            tx.commit().await.map_err(|_| InferenceError::Storage)?;
            return Box::pin(child.run(store, pool, Some(key), parent, shutdown)).await;
        }
        let Progress::Continue(next) =
            Box::pin(turn.dispatch(&mut tx, parent.lease.inference_id, key, chain, batch)).await?
        else {
            return Err(InferenceError::Forbidden);
        };
        tx.commit().await.map_err(|_| InferenceError::Storage)?;
        Ok(Box::new(next))
    }
}
