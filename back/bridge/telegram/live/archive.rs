//! Read-only identity probe. It does not initialize polling or advance cursors.
use super::{
    AccountJournal, AppState, BotApi, Encryption, Error, ROLES, Scope, setup,
};
use sqlx::PgConnection;
use subtle::ConstantTimeEq;

pub(crate) struct VerifiedArchive {
    scope: Scope,
    fingerprint: [u8; 32],
    bot: String,
}

impl crate::app::messenger::adapters::ArchiveProof<str> for VerifiedArchive {
    fn scope(&self) -> Scope { self.scope }

    fn matches_account(&self, scope: Scope, fingerprint: &[u8; 32], bot: Option<&str>) -> bool {
        self.scope == scope && bool::from(fingerprint.ct_eq(&self.fingerprint))
            && bot.is_none_or(|bot| bot == self.bot)
    }
}

impl VerifiedArchive {
    /// Each reopened repeatable-read snapshot must independently prove that
    /// the request is still about this same account and bound polling identity.

    pub(crate) async fn current_many(
        db: &mut PgConnection,
        agent: i32,
        key: &Encryption,
        proofs: &[&crate::app::messenger::adapters::telegram::Proof],
    ) -> Result<Vec<i32>, sqlx::Error> {
        let accounts = proofs.iter().map(|proof| proof.scope())
            .filter(|scope| scope.agent_id == agent)
            .map(|scope| (scope.connection_id, scope.service_id, agent))
            .collect::<Vec<_>>();
        if accounts.is_empty() {
            return Ok(Vec::new());
        }
        let values = crate::app::connection::messenger_account::messenger_values_many_in(
            db, &accounts, "telegram", ROLES,
        ).await?;
        let ids = values.keys().copied().collect::<Vec<_>>();
        let bots = crate::app::messenger::listeners::telegram_bots(db, &ids).await?;
        Ok(proofs.iter().filter_map(|proof| {
            let id = proof.scope().connection_id;
            let current = values.get(&id)?.fingerprint(key).ok()?;
            (proof.scope().agent_id == agent
                && proof.matches_account(proof.scope(), &current, bots.get(&id).map(String::as_str)))
                .then_some(id)
        }).collect())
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
        result=checked(&journal,&api)=>result.ok(),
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
    // The journal just checked the exact credentials used by getMe. Only
    // the independent polling identity still needs verification here.
    let bots = crate::app::messenger::listeners::telegram_bots(&mut tx, &[scope.connection_id])
        .await.ok()?;
    if bots.get(&scope.connection_id).is_some_and(|bot| bot != &proof.bot) {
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
