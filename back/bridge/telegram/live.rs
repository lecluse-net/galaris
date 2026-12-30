//! Connect the Bot API adapter to the active account and canonical inbox.

use std::{collections::BTreeMap, sync::Arc, time::Duration};

use chrono::{DateTime, Utc};
use sqlx::{PgPool, Postgres, Transaction};
use subtle::ConstantTimeEq;

use crate::{
    app::{
        connection::messenger_account::messenger_values_in,
        messenger::external_ingress::{self, IngressError, ObservedText, RoomKind, Scope},
    },
    core::{http::AppState, params::crypto::Encryption},
};

use super::{
    inbound::{Incoming, Policy},
    polling::{Authority, BotApi, Error, Journal, poll_once},
};

pub(crate) mod archive;
mod response;
pub(crate) use response::reply_to_admitted;

const ROLES: &[&str] = &[
    "token",
    "allowed_user_ids",
    "allowed_chat_ids",
    "require_group_mention",
];
const TIMEOUT: &str = "MESSENGER_TELEGRAM_POLL_TIMEOUT_S";
const AGE_LIMIT: &str = "MESSENGER_TELEGRAM_UPDATE_MAX_AGE_SECONDS";
const FILE_LIMIT: &str = "MESSENGER_CONTENT_MAX_MB";

struct Snapshot {
    fingerprint: [u8; 32],
    policy: Policy,
    timeout: u64,
}

impl Snapshot {
    fn matches(&self, current: &Self) -> bool {
        bool::from(self.fingerprint.ct_eq(&current.fingerprint))
            && self.timeout == current.timeout
            && self.policy == current.policy
    }
}

fn ingress_error(error: IngressError) -> Error {
    match error {
        IngressError::Revoked => Error::NoLongerAuthorized,
        IngressError::CursorMoved(current) => {
            tracing::debug!(initialized = current.is_some(), "Telegram polling cursor changed");
            Error::CursorMoved
        }
        IngressError::Invalid => Error::BadResponse,
        IngressError::Storage(_) => Error::Journal,
    }
}

fn number(
    settings: &BTreeMap<String, Option<String>>,
    name: &str,
    default: u64,
    bounds: std::ops::RangeInclusive<u64>,
) -> Result<u64, Error> {
    let value = match settings.get(name).and_then(Option::as_deref) {
        Some(raw) => raw.parse().map_err(|_| Error::Configuration)?,
        None => default,
    };
    bounds
        .contains(&value)
        .then_some(value)
        .ok_or(Error::Configuration)
}

fn group_mention(value: Option<&str>) -> Result<bool, Error> {
    match value.map(str::to_ascii_lowercase).as_deref() {
        None | Some("true" | "yes" | "on" | "1" | "t" | "y") => Ok(true),
        Some("false" | "no" | "off" | "0" | "f" | "n") => Ok(false),
        Some(_) => Err(Error::Configuration),
    }
}

async fn load(
    db: &mut Transaction<'_, Postgres>,
    scope: Scope,
    encryption: &Encryption,
) -> Result<(Snapshot, String), Error> {
    let settings = external_ingress::lock_polling_scope(db, scope, &[TIMEOUT, AGE_LIMIT, FILE_LIMIT])
        .await
        .map_err(ingress_error)?;
    let account = messenger_values_in(
        &mut **db,
        scope.connection_id,
        scope.service_id,
        scope.agent_id,
        scope.protocol,
        ROLES,
    )
    .await
    .map_err(|_| Error::Journal)?
    .ok_or(Error::NoLongerAuthorized)?;
    let fingerprint = account
        .fingerprint(encryption)
        .map_err(|_| Error::Configuration)?;
    let value = |role| {
        account
            .value(role, Some(encryption))
            .map_err(|_| Error::Configuration)
    };
    let token = value("token")?.ok_or(Error::Configuration)?;
    let user_allowlist = value("allowed_user_ids")?.unwrap_or_default();
    let chat_allowlist = value("allowed_chat_ids")?.unwrap_or_default();
    let group_policy = value("require_group_mention")?;
    let mention = group_mention(group_policy.as_deref())?;

    let timeout = number(&settings, TIMEOUT, 30, 1..=50)?;
    let age = number(&settings, AGE_LIMIT, 300, 0..=u64::MAX)?;
    let maximum_bytes = number(&settings, FILE_LIMIT, 1000, 1..=1000)? * 1_000_000;
    let policy = Policy::new(
        &user_allowlist,
        &chat_allowlist,
        mention,
        age,
        maximum_bytes,
    )?;
    Ok((
        Snapshot {
            fingerprint,
            policy,
            timeout,
        },
        token,
    ))
}

struct AccountJournal {
    pool: PgPool,
    scope: Scope,
    encryption: Arc<Encryption>,
    authority: Snapshot,
}

/// Reapply the same private-chat policy as polling, including the verified bot
/// identity. Only the opaque account binding crosses the bridge boundary.
pub(crate) async fn admitted_binding(
    db: &mut Transaction<'_, Postgres>,
    scope: Scope,
    encryption: &Encryption,
    room: &str,
    sender: &str,
    recipient: &str,
) -> Result<[u8; 32], Error> {
    let chat = room.parse::<i64>().map_err(|_| Error::NoLongerAuthorized)?;
    if scope.protocol != "telegram" || chat <= 0 || room != sender {
        return Err(Error::NoLongerAuthorized);
    }
    let (snapshot, token) = load(db, scope, encryption).await?;
    if !snapshot.policy.allowed_target(chat)
        || !token.split_once(':').is_some_and(|(bot, secret)| bot == recipient && !secret.is_empty())
    {
        return Err(Error::NoLongerAuthorized);
    }
    Ok(snapshot.fingerprint)
}

/// For groups the bridge also rechecks both allowlists and the original
/// mention or reply before using an observation under the current policy.
pub(crate) async fn observed_binding(
    db: &mut Transaction<'_, Postgres>,
    scope: Scope,
    encryption: &Encryption,
    input: &external_ingress::input::ExternalInput,
) -> Result<[u8; 32], Error> {
    if input.is_direct() {
        return admitted_binding(
            db,
            scope,
            encryption,
            input.room_id(),
            input.sender_id(),
            input.recipient_id(),
        )
        .await;
    }
    let denied = Error::NoLongerAuthorized;
    let chat = input
        .room_id()
        .parse::<i64>()
        .map_err(|_| Error::NoLongerAuthorized)?;
    let sender = input
        .sender_id()
        .parse::<i64>()
        .map_err(|_| Error::NoLongerAuthorized)?;
    let (snapshot, token) = load(db, scope, encryption).await?;
    if scope.protocol != "telegram"
        || !snapshot
            .policy
            .allowed_group(chat, sender, input.directed())
        || !token
            .split_once(':')
            .is_some_and(|(bot, secret)| bot == input.recipient_id() && !secret.is_empty())
    {
        return Err(denied);
    }
    Ok(snapshot.fingerprint)
}

impl AccountJournal {
    async fn fenced(&self) -> Result<Transaction<'_, Postgres>, Error> {
        let mut db = self.pool.begin().await.map_err(|_| Error::Journal)?;
        let (live, _) = load(&mut db, self.scope, &self.encryption).await?;
        if !self.authority.matches(&live) {
            return Err(Error::NoLongerAuthorized);
        }
        Ok(db)
    }

    async fn health(&self, available: bool) -> Result<(), Error> {
        let mut db = self.fenced().await?;
        crate::app::messenger::listeners::record_poll_health(&mut db, self.scope, available)
            .await
            .map_err(|_| Error::Journal)?;
        db.commit().await.map_err(|_| Error::Journal)
    }

    async fn bind_bot(&self, id: &str) -> Result<Option<i64>, Error> {
        let mut db = self.fenced().await?;
        let cursor = external_ingress::bind_locked_identity(&mut db, self.scope, id)
            .await
            .map_err(ingress_error)?;
        db.commit().await.map_err(|_| Error::Journal)?;
        Ok(cursor)
    }
}

impl Authority for AccountJournal {
    async fn check(&self) -> Result<(), Error> {
        self.fenced()
            .await?
            .commit()
            .await
            .map_err(|_| Error::Journal)
    }
}

impl Journal for AccountJournal {
    async fn idle(&self) -> Result<(), Error> {
        self.health(true).await
    }

    async fn commit(
        &self,
        expected: Option<i64>,
        next: i64,
        input: Option<Incoming>,
    ) -> Result<(), Error> {
        let mut db = self.fenced().await?;
        let observed = input
            .as_ref()
            .map(|message| {
                let observed_at =
                    DateTime::from_timestamp(message.timestamp, 0).ok_or(Error::BadResponse)?;
                let observed = ObservedText {
                    remote_id: &message.remote_message_id,
                    room_id: &message.room_id,
                    room_label: &message.room_label,
                    room_kind: if message.direct {
                        RoomKind::Direct
                    } else {
                        RoomKind::Group
                    },
                    sender_id: &message.sender_id,
                    sender_label: &message.sender_name,
                    sender_profile: &message.sender_profile,
                    recipient_id: &message.recipient_id,
                    recipient_label: &message.recipient_name,
                    text: &message.text,
                    reply_to: message.reply_to.as_deref(),
                    observed_at,
                };
                Ok::<_, Error>((observed, message.files.as_slice()))
            })
            .transpose()?;
        let receipt = external_ingress::record_locked_poll(&mut db, self.scope, expected, next, observed)
            .await
            .map_err(ingress_error)?;
        if receipt.inserted
            && let (Some(source), Some(message)) = (receipt.message, input.as_ref())
            && (message.omitted_attachment || (!message.direct && message.directed))
        {
            external_ingress::input::annotate_poll(
                &mut db,
                self.scope,
                source,
                message.directed,
                message.omitted_attachment,
            )
            .await
            .map_err(ingress_error)?;
        }
        db.commit().await.map_err(|_| Error::Journal)?;
        tracing::trace!(advanced = receipt.cursor == next, observed = receipt.message.is_some(), inserted = receipt.inserted, "Telegram poll committed");
        Ok(())
    }
}

async fn setup(state: &AppState, scope: Scope) -> Result<(AccountJournal, String), Error> {
    if scope.protocol != "telegram" {
        return Err(Error::NoLongerAuthorized);
    }
    let encryption = state.encryption.clone().ok_or(Error::Configuration)?;
    let mut db = state.pool.begin().await.map_err(|_| Error::Journal)?;
    let (authority, token) = load(&mut db, scope, &encryption).await?;
    db.commit().await.map_err(|_| Error::Journal)?;
    Ok((
        AccountJournal {
            pool: state.pool.clone(),
            scope,
            encryption,
            authority,
        },
        token,
    ))
}

/// getMe revalidates the saved account before each attempt and after the
/// response. A diagnostic must not clear a webhook or move the polling cursor.
pub(crate) async fn check_connection(state: &AppState, scope: Scope) -> Option<(String, String)> {
    let (journal, token) = setup(state, scope).await.ok()?;
    let api = BotApi::new(&token).ok()?;
    Some(api.get_me(&journal).await.ok()?.diagnostic())
}

#[cfg(test)]
tokio::task_local! {pub(crate) static POLLING_PEER: String;}

/// A single exact connection's receiver, owned by a Messenger listener
/// registry. The journal stores observations, not admitted rounds or Work.
pub(crate) async fn receive_connection(state: &AppState, scope: Scope) -> Result<(), Error> {
    tokio::select! {
        biased;
        _ = state.shutdown.cancelled() => Ok(()),
        result = async {
            let (journal, token) = setup(state, scope).await?;
            #[cfg(test)]
            let api = POLLING_PEER.try_with(|origin| BotApi::at(origin,&token))
                .map_err(|_| Error::Configuration)??;
            #[cfg(not(test))]
            let api = BotApi::new(&token)?;
            drop(token);
            run(api, journal).await
        } => result,
    }
}

async fn run(api: BotApi, journal: AccountJournal) -> Result<(), Error> {
    let bot = api.get_me(&journal).await?;
    // Verify that a stored cursor belongs to this Bot API identity before
    // deleting the webhook or making any getUpdates acknowledgement.
    let mut cursor = journal.bind_bot(&bot.id().to_string()).await?;
    api.prepare_polling(&journal).await?;
    let mut backoff = Duration::from_secs(1);
    loop {
        let outcome = poll_once(
            &api,
            &journal,
            &bot,
            &journal.authority.policy,
            cursor,
            journal.authority.timeout,
            || Utc::now().timestamp(),
        )
        .await;
        let next = match outcome {
            Ok(next) => next,
            Err(error @ (Error::RateLimited(_) | Error::Transport)) => {
                journal.health(false).await?;
                let delay = match error {
                    Error::RateLimited(delay) => delay.max(backoff),
                    _ => backoff,
                };
                tokio::time::sleep(delay).await;
                backoff = (backoff * 2).min(Duration::from_secs(120));
                continue;
            }
            Err(error) => {
                let _ = journal.health(false).await;
                return Err(error);
            }
        };
        backoff = Duration::from_secs(1);
        if next == cursor {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        cursor = next;
    }
}

#[cfg(test)]
#[path = "tests/live/mod.rs"]
mod tests;
