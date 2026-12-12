//! Read-only identity probe. It does not initialize polling or advance cursors.
use super::{
    AccountJournal, AppState, BotApi, Encryption, Error, ROLES, Scope, messenger_values_in, setup,
};
use sqlx::PgConnection;
use subtle::ConstantTimeEq;

pub(crate) struct VerifiedArchive {
    scope: Scope,
    fingerprint: [u8; 32],
    bot: String,
}

impl VerifiedArchive {
    /// Each reopened repeatable-read snapshot must independently prove that
    /// the request is still about this same account and bound polling identity.
    pub(crate) async fn current(
        &self,
        db: &mut PgConnection,
        agent: i32,
        key: &Encryption,
    ) -> Result<Option<i32>, sqlx::Error> {
        let scope = self.scope;
        if scope.agent_id != agent {
            return Ok(None);
        }
        let Some(values) = messenger_values_in(
            db,
            scope.connection_id,
            scope.service_id,
            agent,
            "telegram",
            ROLES,
        )
        .await?
        else {
            return Ok(None);
        };
        let Ok(current) = values.fingerprint(key) else {
            return Ok(None);
        };
        if !bool::from(current.ct_eq(&self.fingerprint)) {
            return Ok(None);
        }
        let bound=sqlx::query_scalar::<_,Option<String>>(
            "SELECT protocol_cursors->>'telegram_bot' FROM public.messenger_listener_state WHERE connection_id=$1"
        ).bind(scope.connection_id).fetch_optional(db).await?.flatten();
        Ok(bound
            .is_none_or(|value| value == self.bot)
            .then_some(scope.connection_id))
    }
}

async fn checked(journal: &AccountJournal, api: &BotApi) -> Result<VerifiedArchive, Error> {
    let bot = api.get_me(journal).await?;
    Ok(VerifiedArchive {
        scope: journal.scope,
        fingerprint: journal.authority.fingerprint,
        bot: bot.id().to_string(),
    })
}

fn client(token: &str) -> Option<BotApi> {
    #[cfg(test)]
    let api = ARCHIVE_PEER
        .try_with(|origin| BotApi::at(origin, token))
        .ok()?;
    #[cfg(not(test))]
    let api = BotApi::new(token);
    api.ok()
}

pub(crate) async fn verify_archive(state: &AppState, scope: Scope) -> Option<VerifiedArchive> {
    let (journal, token) = setup(state, scope).await.ok()?;
    let api = client(&token)?;
    tokio::select! {
        _=state.shutdown.cancelled()=>None,
        result=tokio::time::timeout(std::time::Duration::from_secs(12),checked(&journal,&api))=>result.ok()?.ok(),
    }
}

pub(crate) async fn download(
    state: &AppState,
    scope: Scope,
    id: &str,
    limit: u64,
) -> Option<(VerifiedArchive, reqwest::Response)> {
    let (journal, token) = setup(state, scope).await.ok()?;
    let api = client(&token)?;
    let proof = checked(&journal, &api).await.ok()?;
    let mut tx = journal.fenced().await.ok()?;
    if proof
        .current(&mut tx, scope.agent_id, state.encryption.as_deref()?)
        .await
        .ok()??
        != scope.connection_id
    {
        return None;
    }
    tx.commit().await.ok()?;
    let body = api.download(&journal, id, limit).await?;
    Some((proof, body))
}

#[cfg(test)]
tokio::task_local! {
    pub(crate) static ARCHIVE_PEER: String;
}
