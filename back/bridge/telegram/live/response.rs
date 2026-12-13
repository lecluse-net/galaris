//! Deliver a reply already authorized by the canonical conversation owner.

use uuid::Uuid;

use crate::app::messenger::external_delivery::{
    self, Anchor, Attempt, Claim, DeliveryBatch, DeliveryError, Sent,
};

use super::{AccountJournal, AppState, Authority, BotApi, DateTime, Error, Scope, setup};
use crate::bridge::telegram::outbound::{Target, chunks};

fn delivery_error(error: DeliveryError) -> Error {
    match error {
        DeliveryError::Revoked => Error::NoLongerAuthorized,
        DeliveryError::Invalid => Error::BadResponse,
        DeliveryError::Conflict => Error::DeliveryConflict,
        DeliveryError::Storage(_) => Error::Journal,
    }
}

/// Internal transport entry point, not a way to admit a message or bypass the
/// caller's Service permissions. The same delivery ID belongs to one reply
/// and must be kept across retries by the canonical caller.
pub(crate) async fn reply_to_admitted(
    state: &AppState,
    scope: Scope,
    source: Uuid,
    delivery_id: Uuid,
    text: &str,
    expected: Option<[u8; 32]>,
) -> Result<Vec<Uuid>, Error> {
    if state.shutdown.is_cancelled() {
        return Err(Error::NoLongerAuthorized);
    }
    let (journal, token) = setup(state, scope).await?;
    if expected.is_some_and(|proof| proof != journal.authority.fingerprint) {
        return Err(Error::NoLongerAuthorized);
    }
    #[cfg(test)]
    let api = super::POLLING_PEER
        .try_with(|origin| BotApi::at(origin, &token))
        .map_err(|_| Error::Configuration)??;
    #[cfg(not(test))]
    let api = BotApi::new(&token)?;
    drop(token);
    deliver(&api, &journal, source, delivery_id, text).await
}

pub(super) async fn deliver(
    api: &BotApi,
    journal: &AccountJournal,
    source: Uuid,
    delivery_id: Uuid,
    text: &str,
) -> Result<Vec<Uuid>, Error> {
    if delivery_id.is_nil() || text.trim().is_empty() {
        return Err(Error::BadResponse);
    }
    let parts: Vec<_> = chunks(text).collect();
    let batch = DeliveryBatch::new(delivery_id, &parts).map_err(delivery_error)?;
    let mut db = journal.fenced().await?;
    let anchor = external_delivery::resolve_anchor(&mut db, journal.scope, source)
        .await
        .map_err(delivery_error)?;
    let target = Target::from_anchor(anchor.room_id(), anchor.remote_id())?;
    if !journal.authority.policy.allowed_target(target.chat_id) {
        return Err(Error::NoLongerAuthorized);
    }
    db.commit().await.map_err(|_| Error::Journal)?;
    let bot = api.get_me(journal).await?;
    if bot.id().to_string() != anchor.bot_id() {
        return Err(Error::NoLongerAuthorized);
    }
    let authority = ReplyAuthority {
        account: journal,
        source,
        expected: &anchor,
    };

    let mut receipts = Vec::with_capacity(batch.part_count() as usize);
    for (part_no, part) in (0..batch.part_count()).zip(parts.iter().copied()) {
        let mut db = journal.fenced().await?;
        let claim = external_delivery::claim(&mut db, journal.scope, &anchor, &batch, part_no)
            .await
            .map_err(delivery_error)?;
        // The send has no provider idempotency key. A persisted in-flight
        // attempt is never sent again, even if the worker crashes below.
        db.commit().await.map_err(|_| Error::Journal)?;
        let attempt = match claim {
            Claim::Attempt(attempt) => attempt,
            Claim::Sent(receipt) => {
                receipts.push(receipt);
                continue;
            }
            Claim::NotSafeToRetry => return Err(Error::DeliveryUnknown),
        };
        let sent = match api
            .send_text(
                &authority,
                target.chat_id,
                part,
                (part_no == 0).then_some(target.reply_id),
            )
            .await
        {
            Ok(sent) => sent,
            Err(error) => {
                settle_unconfirmed(journal, &attempt, error == Error::DeliveryUnknown).await;
                return Err(error);
            }
        };
        let receipt = async {
            let observed_at =
                DateTime::from_timestamp(sent.timestamp, 0).ok_or(Error::BadResponse)?;
            let remote_id = format!("{}:{}", target.chat_id, sent.message_id);
            let mut db = journal.fenced().await?;
            let id = external_delivery::finish(
                &mut db,
                journal.scope,
                &attempt,
                Sent {
                    remote_id: &remote_id,
                    observed_at,
                },
            )
            .await
            .map_err(delivery_error)?;
            db.commit().await.map_err(|_| Error::Journal)?;
            Ok::<_, Error>(id)
        }
        .await;
        match receipt {
            Ok(id) => receipts.push(id),
            Err(_) => {
                // A failed receipt commit cannot undo a provider success.
                // Preserve the no-replay fence even when authority was lost.
                settle_unconfirmed(journal, &attempt, true).await;
                return Err(Error::DeliveryUnknown);
            }
        }
    }
    Ok(receipts)
}

struct ReplyAuthority<'a> {
    account: &'a AccountJournal,
    source: Uuid,
    expected: &'a Anchor,
}

impl Authority for ReplyAuthority<'_> {
    async fn check(&self) -> Result<(), Error> {
        // A 429 retry can follow a long wait. Recheck the contact permission
        // as well as the same bot, room and account before sending again.
        let mut db = self.account.fenced().await?;
        let live = external_delivery::resolve_anchor(&mut db, self.account.scope, self.source)
            .await
            .map_err(delivery_error)?;
        if live.room_id() != self.expected.room_id()
            || live.remote_id() != self.expected.remote_id()
            || live.bot_id() != self.expected.bot_id()
            || live.sender_id() != self.expected.sender_id()
        {
            return Err(Error::NoLongerAuthorized);
        }
        db.commit().await.map_err(|_| Error::Journal)
    }
}

async fn settle_unconfirmed(journal: &AccountJournal, attempt: &Attempt, unknown: bool) {
    // Both operations only settle this opaque, already claimed attempt.
    // They never authorize a new effect or revive a terminal receipt.
    if let Ok(mut db) = journal.pool.begin().await {
        let result = if unknown {
            external_delivery::mark_unknown(&mut db, journal.scope, attempt).await
        } else {
            external_delivery::reject(&mut db, journal.scope, attempt).await
        };
        if result.is_ok() {
            let _ = db.commit().await;
        }
    }
}
