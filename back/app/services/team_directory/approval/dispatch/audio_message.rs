//! The approved recipient and configured voice must still match at publication.
use super::*;
use crate::app::services::providers::mcp::native::{Context, audio_message};

impl Claim {
    pub(super) async fn send_audio(
        &self,
        pool: &PgPool,
        key: &Encryption,
        shutdown: CancellationToken,
    ) -> Result<Value, InferenceError> {
        let effect = self.effect.as_ref().ok_or(DENY)?;
        let DirectoryApprovalInput::Service(change) = &self.proposal.arguments else {
            return Err(DENY);
        };
        let mut tx = pool.begin().await.map_err(storage)?;
        self.recheck(&mut tx, key).await?;
        let held = waiting_tool(&mut tx, key, effect.source.work_id, self.id, true)
            .await?.ok_or(DENY)?;
        let context = Context::Work { claim: held.claim, lease_token: held.lease_token };
        let grant = audio_message::approved(&mut tx, &context, &effect.call).await?;
        let state = crate::core::http::AppState {
            pool: pool.clone(),
            encryption: Some(std::sync::Arc::new(key.clone())),
            secure_cookies: false,
            shutdown: shutdown.clone(),
        };
        let bytes = tokio::select! {
            biased;
            _ = shutdown.cancelled() => return Err(DENY),
            result = Box::pin(grant.synthesize(state, tx, &context, &effect.call)) => result?,
        };
        let mut tx = pool.begin().await.map_err(storage)?;
        self.recheck(&mut tx, key).await?;
        let grant = audio_message::approved(&mut tx, &context, &effect.call).await?;
        let (receipt, pending) = grant.deliver(&mut tx, &context, &effect.call, &bytes, None).await?;
        let after = change.snapshot(&mut tx, self.proposal.agent_id, self.proposal.scope, key).await?;
        self.record_in(&mut tx, key, &receipt, &after).await?;
        let file = pending.ok_or(DENY)?;
        tokio::spawn(async move {
            file.publish().await?;
            tx.commit().await.map_err(storage)
        }).await.map_err(|_| InferenceError::Storage)??;
        Ok(receipt)
    }
}
