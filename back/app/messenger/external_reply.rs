//! Route replies using the already locked sender, recipient and account.
//! Callers retain the transaction, lease and delivery identifier.
use sqlx::{Postgres, Transaction};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[cfg(room_polling)]
use super::polling;
use super::{
    external_delivery::{DeliveryError, resolve_referrer},
    external_ingress::{Scope, input},
};
use crate::{
    app::inference::contracts::InferenceError,
    bridge::{matrix, one_bot, telegram::live as telegram, whatsapp},
    core::{crypto::Encryption, http::AppState},
};

type Tx<'a> = Transaction<'a, Postgres>;
const DENIED: InferenceError = InferenceError::Forbidden;

pub(crate) async fn serve_inbox(state: AppState, shutdown: CancellationToken) {
    #[cfg(room_polling)]
    polling::serve(state, shutdown).await;
    #[cfg(not(room_polling))]
    let _ = (state, shutdown);
}

pub(crate) async fn observed_binding(
    tx: &mut Tx<'_>,
    scope: Scope,
    key: &Encryption,
    row: &input::ExternalInput,
) -> Result<[u8; 32], InferenceError> {
    telegram::observed_binding(tx, scope, key, row).await.map_err(|error| match error {
        crate::bridge::telegram::polling::Error::Journal => InferenceError::Storage,
        _ => DENIED,
    })
}

pub(crate) async fn account_binding(
    tx: &mut Tx<'_>,
    scope: Scope,
    key: &Encryption,
    row: &input::ExternalInput,
) -> Result<[u8; 32], InferenceError> {
    let room = row.room_id();
    let sender = row.sender_id();
    let bot = row.recipient_id();
    let delivery_error = |error| match error {
        DeliveryError::Storage(_) => InferenceError::Storage,
        _ => DENIED,
    };
    Ok(match scope.protocol {
        "matrix" => {
            matrix::admitted_room_binding(tx, scope, key, room, sender, bot, row.is_direct())
                .await?
        }
        "whatsapp" => whatsapp::admitted_binding(tx, scope, key, room, sender, bot)
            .await
            .map_err(delivery_error)?,
        #[cfg(room_polling)]
        polling::PROTOCOL => {
            polling::admitted_binding(tx, scope, key, row.id())
                .await
                .map_err(delivery_error)?
        }
        "one_bot" => {
            one_bot::admitted_binding(tx, scope, key, room, sender, bot, row.is_direct())
                .await
                .map_err(delivery_error)?
        }
        "telegram" => observed_binding(tx, scope, key, row).await?,
        _ => return Err(DENIED),
    })
}

pub(crate) async fn referrer_binding(
    tx: &mut Tx<'_>,
    channel: Scope,
    key: &Encryption,
    source: Uuid,
    platform: Option<&str>,
    base: Option<&str>,
) -> Result<[u8; 32], InferenceError> {
    let anchor = resolve_referrer(tx, channel, source).await.map_err(|_| DENIED)?;
    let room = anchor.room_id();
    let sender = anchor.sender_id();
    let bot = anchor.bot_id();
    match channel.protocol {
        "one_bot" => one_bot::proof(tx, channel, key, platform.ok_or(DENIED)?, &anchor).await.map_err(|_| DENIED),
        #[cfg(room_polling)]
        polling::PROTOCOL => polling::binding(tx, channel, key, base.ok_or(DENIED)?, &anchor).await.map_err(|_| DENIED),
        "whatsapp" => whatsapp::admitted_binding(tx, channel, key, room, sender, bot).await.map_err(|_| DENIED),
        "telegram" => telegram::admitted_binding(tx, channel, key, room, sender, bot).await.map_err(|_| DENIED),
        "matrix" => matrix::admitted_binding(tx, channel, key, room, sender, bot).await,
        _ => Err(DENIED),
    }
}

pub(crate) enum Target {
    Admitted,
    Referrer,
}

pub(crate) async fn send(
    state: &AppState,
    scope: Scope,
    source: Uuid,
    delivery: Uuid,
    text: &str,
    proof: [u8; 32],
    target: Target,
) -> Option<Vec<Uuid>> {
    match (scope.protocol, target) {
        ("one_bot", Target::Referrer) => one_bot::reply(state, scope, source, delivery, text, proof).await.ok(),
        ("one_bot", Target::Admitted) => one_bot::reply_to_admitted(state, scope, source, delivery, text, proof).await.ok(),
        #[cfg(room_polling)]
        (polling::PROTOCOL, Target::Referrer) => polling::reply(state, scope, source, delivery, text, proof).await.ok(),
        #[cfg(room_polling)]
        (polling::PROTOCOL, Target::Admitted) => polling::reply_to_admitted(state, scope, source, delivery, text, proof).await.ok(),
        ("whatsapp", _) => whatsapp::reply_to_admitted(state, scope, source, delivery, text, proof).await.ok(),
        ("telegram", _) => telegram::reply_to_admitted(state, scope, source, delivery, text, Some(proof)).await.ok(),
        ("matrix", _) => matrix::reply_to_admitted(state, scope, source, delivery, text, proof).await.ok(),
        _ => None,
    }
}

#[cfg(room_polling)]
pub(crate) use crate::bridge::room_polling::talk::Reply;
#[cfg(room_polling)]
pub(crate) async fn poll_replies(
    state: &AppState,
    scope: Scope,
    source: Uuid,
    expected: [u8; 32],
    after: u64,
) -> Result<(u64, Vec<Reply>), DeliveryError> {
    polling::replies(state, scope, source, expected, after).await
}

#[cfg(room_polling)]
pub(crate) struct Polling {
    pub protocol: &'static str,
    pub cursor: &'static str,
    pub deadline: &'static str,
}

#[cfg(room_polling)]
pub(crate) const POLLING: Polling = Polling {
    protocol: polling::PROTOCOL,
    cursor: crate::bridge::room_polling::talk::CURSOR,
    deadline: crate::bridge::room_polling::talk::DEADLINE,
};
