//! Keep delivery authority, receipts and admission in Messenger. The provider
//! supplies the room snapshot and performs only the requested network exchange.
use super::{
    external_delivery::{self, Anchor, Claim, DeliveryBatch, DeliveryError, Sent},
    external_ingress::{RoomKind, Scope, ObservedText, push},
    remote::{self, Account},
};
use crate::{
    bridge::room_polling::{history, talk as wire},
    core::{http::AppState, crypto::Encryption},
};
use serde_json::{Value,json};
use sha2::{Digest,Sha256};
use sqlx::{Postgres,Transaction};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use futures_util::{StreamExt,stream};
use std::time::Duration;
use tokio::time::Instant;

pub(crate) use wire::PROTOCOL;
type Tx<'a> = Transaction<'a, Postgres>;
const DENIED: DeliveryError = DeliveryError::Revoked;

pub(crate) async fn binding(
    tx: &mut Tx<'_>,
    scope: Scope,
    key: &Encryption,
    base: &str,
    anchor: &Anchor,
) -> Result<[u8; 32], DeliveryError> {
    proof(tx, scope, key, Some(base), anchor, None).await
}

pub(crate) async fn admitted_binding(
    tx: &mut Tx<'_>,
    scope: Scope,
    key: &Encryption,
    source: Uuid,
) -> Result<[u8; 32], DeliveryError> {
    let anchor = external_delivery::resolve_anchor(tx, scope, source).await?;
    proof(tx, scope, key, None, &anchor, None).await
}

async fn proof(
    tx: &mut Tx<'_>,
    scope: Scope,
    key: &Encryption,
    base: Option<&str>,
    anchor: &Anchor,
    transport: Option<&Account>,
) -> Result<[u8; 32], DeliveryError> {
    let (values, current) = remote::binding(tx, scope).await.ok_or(DENIED)?;
    if scope.protocol != PROTOCOL
        || base.is_some_and(|url| url != current)
        || values
            .value("login", Some(key))
            .map_err(|_| DENIED)?
            .as_deref()
            != Some(anchor.bot_id())
        || !wire::valid_token(anchor.room_id())
    {
        return Err(DENIED);
    }
    if base.is_none() && !wire::bound(tx, scope.connection_id, &current, anchor.bot_id()).await? {
        return Err(DENIED);
    }
    let fingerprint = values.fingerprint(key).map_err(|_| DENIED)?;
    if transport.is_some_and(|client| !client.matches_binding(scope, &current, fingerprint)) {
        return Err(DENIED);
    }
    let mut proof = json!([
            current,
            fingerprint,
            anchor.room_id(),
            anchor.sender_id(),
            anchor.remote_id()
        ]);
    if matches!(anchor.room_kind(), RoomKind::Group) {
        if base.is_some() {
            return Err(DENIED);
        }
        proof.as_array_mut().ok_or(DENIED)?.push(json!("group"));
    }
    Ok(Sha256::digest(proof.to_string()).into())
}

async fn checked(
    tx: &mut Tx<'_>,
    state: &AppState,
    account: &Account,
    source: Uuid,
    expected: [u8; 32],
    referrer: bool,
) -> Result<Anchor, DeliveryError> {
    let scope = account.scope();
    let anchor = if referrer {
        external_delivery::resolve_referrer(tx, scope, source).await?
    } else {
        external_delivery::resolve_anchor(tx, scope, source).await?
    };
    if proof(
        tx,
        scope,
        state.encryption.as_deref().ok_or(DENIED)?,
        referrer.then_some(account.base.as_str()),
        &anchor,
        Some(account),
    )
    .await?
        != expected
    {
        return Err(DENIED);
    }
    Ok(anchor)
}

async fn open(
    state: &AppState,
    scope: Scope,
    source: Uuid,
    expected: [u8; 32],
    referrer: bool,
) -> Result<(Account, Anchor), DeliveryError> {
    let account = Account::load(state, scope).await.ok_or(DENIED)?;
    let mut tx = state.pool.begin().await?;
    let anchor = checked(&mut tx, state, &account, source, expected, referrer).await?;
    tx.commit().await?;
    let group = matches!(anchor.room_kind(), RoomKind::Group);
    if (group && referrer)
        || !wire::participants(&account, anchor.room_id(), anchor.bot_id(), group)
            .await
            .is_some_and(|members| members.contains(anchor.sender_id()))
    {
        return Err(DENIED);
    }
    Ok((account, anchor))
}

pub(crate) async fn reply_to_admitted(
    state: &AppState,
    scope: Scope,
    source: Uuid,
    delivery: Uuid,
    text: &str,
    expected: [u8; 32],
) -> Result<Vec<Uuid>, DeliveryError> {
    send(state, scope, source, delivery, text, expected, false).await
}

pub(crate) async fn reply(
    state: &AppState,
    scope: Scope,
    source: Uuid,
    delivery: Uuid,
    text: &str,
    expected: [u8; 32],
) -> Result<Vec<Uuid>, DeliveryError> {
    send(state, scope, source, delivery, text, expected, true).await
}

async fn send(
    state: &AppState,
    scope: Scope,
    source: Uuid,
    delivery: Uuid,
    text: &str,
    expected: [u8; 32],
    referrer: bool,
) -> Result<Vec<Uuid>, DeliveryError> {
    let (account, anchor) = open(state, scope, source, expected, referrer).await?;
    let send = wire::prepare(&account, anchor.room_id(), anchor.remote_id(), text).ok_or(DENIED)?;
    let parts = [text];
    let batch = DeliveryBatch::new(delivery, &parts)?;
    let mut tx = state.pool.begin().await?;
    let current = checked(&mut tx, state, &account, source, expected, referrer).await?;
    let attempt = match external_delivery::claim(&mut tx, scope, &current, &batch, 0).await? {
        Claim::Sent(id) => return Ok(vec![id]),
        Claim::NotSafeToRetry => return Err(DeliveryError::Conflict),
        Claim::Attempt(a) => a,
    };
    tx.commit().await?;
    let receipt = tokio::select! {
        biased;
        _=state.shutdown.cancelled()=>None,
        result=wire::deliver(send, anchor.bot_id(), anchor.room_id())=>result,
    };
    let mut tx = state.pool.begin().await?;
    let Some(remote) = receipt
    else {
        external_delivery::mark_unknown(&mut tx, scope, &attempt).await?;
        tx.commit().await?;
        return Err(DeliveryError::Conflict);
    };
    checked(&mut tx, state, &account, source, expected, referrer).await?;
    let id = external_delivery::finish(
        &mut tx,
        scope,
        &attempt,
        Sent {
            remote_id: &remote.to_string(),
            observed_at: chrono::Utc::now(),
        },
    )
    .await?;
    tx.commit().await?;
    Ok(vec![id])
}

pub(crate) async fn replies(
    state: &AppState, scope: Scope, source: Uuid, expected: [u8;32], after: u64,
) -> Result<(u64, Vec<wire::Reply>), DeliveryError> {
    let (account, anchor) = open(state, scope, source, expected, true).await?;
    wire::replies(&account, anchor.room_id(), anchor.sender_id(), after).await.map_err(Into::into)
}

impl From<wire::Error> for DeliveryError {
    fn from(error: wire::Error) -> Self {
        match error {
            wire::Error::Revoked => Self::Revoked,
            wire::Error::Conflict => Self::Conflict,
            wire::Error::Storage(error) => Self::Storage(error),
        }
    }
}

pub(super) async fn scopes(pool: &sqlx::PgPool, connections: Option<&[i32]>) -> Result<Vec<Scope>,sqlx::Error> {
    Ok(wire::scopes(pool, connections).await?.into_iter()
        .filter_map(|(connection_id, service_id, agent_id, configured)| {
            crate::app::connection::messenger_account::matches_protocol(&configured, PROTOCOL)
                .then_some(Scope { connection_id, service_id, agent_id, protocol: PROTOCOL })
        }).collect())
}
pub(crate) async fn serve(state: AppState, shutdown: CancellationToken) {
    tokio::select! {
        biased;
        _ = shutdown.cancelled() => {}
        _ = supervise(&state) => {}
    }
}

async fn supervise(state: &AppState) {
    use crate::core::params;
    use wire::{INTERVAL,POLL};

    let mut discovery = crate::app::signals::LISTENERS.clock(POLL);
    let mut running = std::collections::HashSet::new();
    let mut polls = stream::FuturesUnordered::new();
    loop {
        tokio::select! {
            biased;
            Some(done) = polls.next(), if !polls.is_empty() => {
                running.remove(&done);
            }
            _ = discovery.tick() => {
                let accounts = match scopes(&state.pool, None).await {
                    Ok(found) => found,
                    Err(error) => {
                        tracing::warn!(%error, "Provider account discovery failed");
                        discovery.retry();
                        continue;
                    }
                };
                if accounts.is_empty() {
                    discovery.scanned(false);
                    continue;
                }
                let configured = params::stored_value(&state.pool, INTERVAL).await.ok().flatten();
                let delay = params::normalized_runtime_value(INTERVAL, configured.as_deref())
                    .and_then(|value| value.parse::<f64>().ok())
                    .and_then(|value| Duration::try_from_secs_f64(value).ok());
                if let Some(at) = delay.and_then(|delay| Instant::now().checked_add(delay)) {
                    discovery.at(at);
                } else {
                    discovery.retry();
                }
                // A slow account must neither stall the other connections
                // nor consume the same checkpoint twice on a settings wake.
                for scope in accounts {
                    if running.insert(scope.connection_id) {
                        polls.push(async move {
                            if let Some(account) = Account::load(state, scope).await
                                && wire::synchronize(&state.pool, &account).await.is_err()
                            {
                                tracing::warn!(connection_id = scope.connection_id, "Provider inbox synchronization deferred");
                            }
                            scope.connection_id
                        });
                    }
                }
            }
        }
    }
}

impl wire::Receiver for Account {
    async fn current(&self, tx: &mut Tx<'_>) -> bool { self.current(tx).await }

    async fn record(&self, tx: &mut Tx<'_>, token: &str, group: bool, recipient: &str,
        item: &history::Message, parent: Option<&str>, observed_at: chrono::DateTime<chrono::Utc>,
    ) -> Result<(Uuid,bool),wire::Error> {
        let files = item.files.iter().map(super::native_history::provider::received_file).collect::<Vec<_>>();
        push::record_locked_files(
            tx, self.scope(),
            ObservedText {
                remote_id: &item.id,
                room_id: token,
                room_label: &item.label,
                room_kind: if group {
                    RoomKind::Group
                } else {
                    RoomKind::Direct
                },
                sender_id: &item.sender,
                sender_label: &item.label,
                sender_profile: &Value::Null,
                recipient_id: recipient,
                recipient_label: "",
                text: &item.text,
                reply_to: parent,
                observed_at,
            },
            &files,
        ).await.map_err(ingress_error)
    }

    async fn admit(&self, tx: &mut Tx<'_>, source: Uuid) -> Result<(),wire::Error> {
        crate::app::messenger::response::request_external(tx, self.scope(), source)
            .await.map(|_| ()).map_err(ingress_error)
    }
}

fn ingress_error(error: super::external_ingress::IngressError) -> wire::Error {
    match error {
        super::external_ingress::IngressError::Storage(error) => wire::Error::Storage(error),
        super::external_ingress::IngressError::Revoked => wire::Error::Revoked,
        _ => wire::Error::Conflict,
    }
}
