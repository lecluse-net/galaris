//! Deliver due native Chat pushes after rechecking live authority and presence.

use std::{sync::Arc, time::Duration};

use chrono::Utc;
use futures_util::{StreamExt, future::BoxFuture, stream};
use reqwest::{Method, StatusCode};
use serde_json::json;
use socketioxide::SocketIo;
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::{
    inbox_router,
    push_delivery::{self, Claim, Dispatch, Outcome},
    push_service,
    push_wire::{self, Envelope},
};
use crate::{
    app::messenger::native_input::visible_message_text,
    core::{
        outbound_https,
        params::{self, crypto::Encryption, web_push},
        websocket,
    },
};

const SEND_TIMEOUT: Duration = Duration::from_secs(15);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const DEFAULT_SUBJECT: &str = "mailto:admin@localhost";

pub(crate) struct Worker {
    pool: PgPool,
    encryption: Arc<Encryption>,
}

impl Worker {
    /// Boot without depending on optional identity or synchronized tables.
    pub(crate) fn new(pool: PgPool, encryption: Arc<Encryption>) -> Self {
        Self { pool, encryption }
    }

    pub(crate) async fn serve(self, io: SocketIo, shutdown: CancellationToken) {
        let mut tick = crate::app::signals::PUSH.clock(Duration::from_secs(1));
        let displayed =
            |user, room| websocket::is_displayed_by_user(&io, user, &format!("ChatRoom:{room}"));
        loop {
            tokio::select! { biased; _ = shutdown.cancelled() => return, _ = tick.tick() => {} }
            let delay = tokio::select! {
                biased;
                _ = shutdown.cancelled() => return,
                delay = push_delivery::next_delay(&self.pool) => delay,
            };
            match delay {
                Ok(None) => continue,
                Ok(Some(delay)) if !delay.is_zero() => {
                    tick.after(delay.max(Duration::from_secs(1)));
                    continue;
                }
                Err(error) => {
                    log_storage(&error);
                    tick.retry();
                    continue;
                }
                Ok(Some(_)) => {}
            }
            let batch = tokio::select! { biased; _ = shutdown.cancelled() => return, batch = self.claim_batch() => batch };
            match batch {
                Ok(claims) => {
                    stream::iter(claims)
                        .for_each_concurrent(4, |claim| {
                            let worker = &self;
                            let displayed = &displayed;
                            let shutdown = &shutdown;
                            async move {
                                if shutdown.is_cancelled() {
                                    return;
                                }
                                if let Err(error) =
                                    worker.process(&claim, displayed, &HttpsTransport).await
                                {
                                    log_storage(&error);
                                }
                            }
                        })
                        .await
                }
                Err(error) => log_storage(&error),
            }
            // Reconcile skipped locks, any remaining batch or a missing key.
            tick.retry();
        }
    }

    async fn claim_batch(&self) -> Result<Vec<Claim>, sqlx::Error> {
        if push_service::identity(&self.pool, &self.encryption).await.is_none() {
            return Ok(Vec::new());
        }
        let mut db = self.pool.begin().await?;
        let batch = push_delivery::claim(&mut db).await?;
        db.commit().await?;
        Ok(batch)
    }

    async fn process(
        &self,
        claim: &Claim,
        displayed: &(impl Fn(i32, Uuid) -> bool + Sync),
        transport: &impl Transport,
    ) -> Result<(), sqlx::Error> {
        // Keep the device, active scope, and membership fenced until this
        // single bounded provider request has a result. An old claim cannot
        // send after device reassignment or settle somebody else's attempt.
        let mut db = self.pool.begin().await?;
        let outcome = match push_delivery::prepare(&mut db, claim).await? {
            Some(dispatch) if !displayed(dispatch.user_id, dispatch.room_id) => {
                let identity = match web_push::read_locked(&mut db, &self.encryption).await {
                    Ok(Some(identity)) => identity,
                    _ => {
                        // The key could disappear between claim and dispatch.
                        // Roll back before deferring, including after a failed NOWAIT read.
                        db.rollback().await?;
                        let mut retry = self.pool.begin().await?;
                        push_delivery::defer_identity(&mut retry, claim).await?;
                        return retry.commit().await;
                    }
                };
                let subject = params::stored_value_in(&mut *db, "WEB_PUSH_VAPID_SUBJECT")
                    .await?
                    .unwrap_or_else(|| DEFAULT_SUBJECT.to_owned());
                let unread = inbox_router::unread(&mut db, dispatch.user_id).await?;
                let payload = notification(&dispatch, unread);
                match push_wire::envelope(
                    &dispatch,
                    &self.encryption,
                    &identity,
                    &subject,
                    Utc::now().timestamp(),
                    &payload,
                ) {
                    Ok(request) if !displayed(dispatch.user_id, dispatch.room_id) => {
                        tokio::time::timeout(SEND_TIMEOUT, transport.send(request))
                            .await
                            .unwrap_or(Outcome::Retryable)
                    }
                    Ok(_) => Outcome::Cancelled,
                    Err(push_wire::Error::InvalidDevice | push_wire::Error::PayloadTooLarge) => {
                        Outcome::Rejected
                    }
                    Err(_) => Outcome::Retryable,
                }
            }
            _ => Outcome::Cancelled,
        };
        push_delivery::finish(&mut db, claim, outcome).await?;
        db.commit().await
    }
}

trait Transport: Sync {
    fn send(&self, request: Envelope) -> BoxFuture<'_, Outcome>;
}

struct HttpsTransport;

impl Transport for HttpsTransport {
    fn send(&self, request: Envelope) -> BoxFuture<'_, Outcome> {
        Box::pin(async move {
            let outcome = outbound_https::send(
                Method::POST,
                request.endpoint,
                request.headers,
                Some(request.body),
                CONNECT_TIMEOUT,
                SEND_TIMEOUT,
            )
            .await;
            match outcome {
                Ok(response) => classify(response.status()),
                Err(outbound_https::Error::Refused) => Outcome::Rejected,
                Err(outbound_https::Error::Unavailable) => Outcome::Retryable,
            }
        })
    }
}

fn classify(status: StatusCode) -> Outcome {
    match status {
        StatusCode::NOT_FOUND | StatusCode::GONE => Outcome::Gone,
        StatusCode::TOO_MANY_REQUESTS => Outcome::Retryable,
        status if status.is_success() => Outcome::Sent,
        status if status.is_server_error() => Outcome::Retryable,
        _ => Outcome::Rejected,
    }
}

fn notification(
    dispatch: &Dispatch,
    unread: i64,
) -> p256::elliptic_curve::zeroize::Zeroizing<Vec<u8>> {
    fn label(value: &str, max: usize) -> String {
        value
            .trim()
            .chars()
            .take(max)
            .map(|character| {
                if character.is_control() {
                    ' '
                } else {
                    character
                }
            })
            .collect()
    }
    let title = label(&dispatch.label, 200);
    let title = if title.is_empty() { "Galaris" } else { &title };
    let name = dispatch
        .sender
        .as_deref()
        .map(|value| label(value, 160))
        .filter(|value| !value.is_empty());
    let text = if dispatch.show_preview {
        label(&visible_message_text(&dispatch.text), 180)
    } else {
        String::new()
    };
    let body = match (name, text.is_empty()) {
        (Some(name), true) => name,
        (None, true) => title.to_owned(),
        (Some(name), false) => format!("{name}: {text}"),
        (None, false) => text,
    };
    let value = json!({
        "title":title,"body":body,"icon":"/pwa/icon-192.png","badge":"/pwa/icon-192.png",
        "tag":format!("chat-message-{}", dispatch.message_id), "unreadCount":unread,
        "data":{"url":format!("/chat?room={}", dispatch.room_id),"roomId":dispatch.room_id,"messageId":dispatch.message_id},
    });
    p256::elliptic_curve::zeroize::Zeroizing::new(
        serde_json::to_vec(&value).expect("fixed Web Push value"),
    )
}

fn log_storage(error: &sqlx::Error) {
    let state = error.as_database_error().and_then(|entry| entry.code());
    tracing::warn!(
        sqlstate = state.as_deref().unwrap_or("unknown"),
        "Could not reconcile a Chat Web Push delivery"
    );
}

#[cfg(test)]
mod tests;
