//! Long polling for Telegram. Only ack a cursor already accepted by Messenger.

use std::{collections::BTreeSet, future::Future, time::Duration};

use reqwest::{Client, StatusCode};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use url::Url;

use super::inbound::{self, BotIdentity, Incoming, Policy, Update};

const MAX_REPLY_BYTES: usize = 16 * 1024 * 1024;
const MAX_UPDATES: usize = 100;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Error {
    Configuration,
    Transport,
    RateLimited(Duration),
    Rejected,
    BadResponse,
    ReplyTooLarge,
    NoLongerAuthorized,
    CursorMoved,
    Journal,
    DeliveryConflict,
    DeliveryUnknown,
}

pub(crate) struct BotApi {
    root: Url,
    http: Client,
    expected_bot: i64,
}

#[derive(Deserialize)]
struct Envelope<T> {
    ok: bool,
    result: Option<T>,
    error_code: Option<u16>,
    parameters: Option<ResponseParameters>,
}

#[derive(Deserialize)]
struct ResponseParameters {
    retry_after: Option<u64>,
}

#[derive(Deserialize)]
struct SentMessage {
    message_id: i64,
    date: i64,
    chat: RemoteChat,
    #[serde(rename = "from")]
    sender: RemoteSender,
}

#[derive(Deserialize)]
struct RemoteChat {
    id: i64,
}

#[derive(Deserialize)]
struct RemoteSender {
    id: i64,
    is_bot: bool,
}

pub(super) struct Delivered {
    pub(super) message_id: i64,
    pub(super) timestamp: i64,
}

impl BotApi {
    pub(crate) fn new(token: &str) -> Result<Self, Error> {
        Self::at("https://api.telegram.org/", token)
    }

    pub(super) fn at(origin: &str, token: &str) -> Result<Self, Error> {
        let Some((id, secret)) = token.split_once(':') else {
            return Err(Error::Configuration);
        };
        if id.is_empty()
            || !id.bytes().all(|byte| byte.is_ascii_digit())
            || secret.is_empty()
            || token.len() > 256
            || !secret
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        {
            return Err(Error::Configuration);
        }
        let expected_bot = id
            .parse::<i64>()
            .ok()
            .filter(|value| *value > 0)
            .ok_or(Error::Configuration)?;
        let mut root = Url::parse(origin).map_err(|_| Error::Configuration)?;
        root.path_segments_mut()
            .map_err(|_| Error::Configuration)?
            .pop_if_empty()
            .push(&format!("bot{token}"));
        if rustls::crypto::CryptoProvider::get_default().is_none() {
            let _ = rustls::crypto::ring::default_provider().install_default();
        }
        let http = Client::builder()
            .https_only(root.scheme() == "https")
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .connect_timeout(Duration::from_secs(10))
            .build()
            // reqwest errors may display the credential embedded in the URL.
            .map_err(|_| Error::Transport)?;
        Ok(Self {
            root,
            http,
            expected_bot,
        })
    }

    pub(crate) async fn get_me<J: Authority>(&self, journal: &J) -> Result<BotIdentity, Error> {
        let bot: BotIdentity = self.retry(journal, "getMe", json!({}), 10).await?;
        journal.check().await?;
        if !bot.verified_bot() || bot.id() != self.expected_bot {
            return Err(Error::Rejected);
        }
        Ok(bot)
    }

    pub(crate) async fn prepare_polling<J: Authority>(&self, journal: &J) -> Result<(), Error> {
        let cleared: bool = self
            .retry(
                journal,
                "deleteWebhook",
                json!({"drop_pending_updates": false}),
                10,
            )
            .await?;
        if !cleared {
            return Err(Error::Rejected);
        }
        journal.check().await
    }

    pub(super) async fn send_text<J: Authority>(
        &self,
        journal: &J,
        chat_id: i64,
        text: &str,
        reply_id: Option<i64>,
    ) -> Result<Delivered, Error> {
        let mut request = json!({"chat_id": chat_id, "text": text});
        if let Some(message_id) = reply_id {
            request["reply_parameters"] = json!({"message_id": message_id});
        }
        for attempt in 0..3 {
            // A retry is only safe if Telegram explicitly rejected the last
            // request due to rate limiting. Recheck authority before each try.
            journal.check().await?;
            match self.call::<SentMessage>("sendMessage", &request, 30).await {
                Err(Error::RateLimited(delay)) if attempt < 2 => tokio::time::sleep(delay).await,
                Err(Error::Transport | Error::BadResponse | Error::ReplyTooLarge) => {
                    // The Bot API has no idempotency key and may already have
                    // applied the send. Do not retry on unknown delivery.
                    return Err(Error::DeliveryUnknown);
                }
                Err(error) => return Err(error),
                Ok(sent) => {
                    if sent.chat.id != chat_id
                        || !sent.sender.is_bot
                        || sent.sender.id != self.expected_bot
                        || sent.message_id <= 0
                        || sent.date <= 0
                    {
                        return Err(Error::DeliveryUnknown);
                    }
                    return Ok(Delivered {
                        message_id: sent.message_id,
                        timestamp: sent.date,
                    });
                }
            }
        }
        unreachable!("final retry returns the upstream outcome")
    }

    async fn updates<J: Authority>(
        &self,
        journal: &J,
        offset: Option<i64>,
        timeout: u64,
    ) -> Result<Vec<Update>, Error> {
        let mut request = json!({"timeout": timeout, "limit": MAX_UPDATES, "allowed_updates": ["message", "edited_message"]});
        if let Some(offset) = offset {
            request["offset"] = json!(offset);
        }
        let updates: Vec<Update> = self
            .retry(journal, "getUpdates", request, timeout + 10)
            .await?;
        if updates.len() > MAX_UPDATES
            || updates
                .iter()
                .any(|update| update.update_id < 0 || update.update_id == i64::MAX)
        {
            return Err(Error::BadResponse);
        }
        Ok(updates)
    }

    // All operations offered here are replay-safe. In particular getUpdates
    // acknowledges only offsets the caller has already persisted.
    async fn retry<T: DeserializeOwned, J: Authority>(
        &self,
        journal: &J,
        operation: &str,
        request: Value,
        deadline_seconds: u64,
    ) -> Result<T, Error> {
        for attempt in 0..3 {
            journal.check().await?;
            match self.call(operation, &request, deadline_seconds).await {
                Err(Error::Transport) if attempt < 2 => {
                    tokio::time::sleep(Duration::from_secs(1 << attempt)).await;
                }
                Err(Error::RateLimited(delay)) if attempt < 2 => tokio::time::sleep(delay).await,
                result => return result,
            }
        }
        unreachable!("final retry returns the upstream outcome")
    }

    async fn call<T: DeserializeOwned>(
        &self,
        operation: &str,
        request: &Value,
        deadline_seconds: u64,
    ) -> Result<T, Error> {
        let mut url = self.root.clone();
        url.path_segments_mut()
            .map_err(|_| Error::Configuration)?
            .push(operation);
        let mut response = self
            .http
            .post(url)
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .timeout(Duration::from_secs(deadline_seconds))
            .body(request.to_string())
            .send()
            .await
            .map_err(|_| Error::Transport)?;
        let status = response.status();
        if status.is_server_error() {
            return Err(Error::Transport);
        }
        if !(status.is_success() || status == StatusCode::TOO_MANY_REQUESTS) {
            return Err(Error::Rejected);
        }
        if response
            .content_length()
            .is_some_and(|size| size > MAX_REPLY_BYTES as u64)
        {
            return Err(Error::ReplyTooLarge);
        }
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| Error::Transport)? {
            if chunk.len() > MAX_REPLY_BYTES - body.len() {
                return Err(Error::ReplyTooLarge);
            }
            body.extend_from_slice(&chunk);
        }
        let envelope = serde_json::from_slice::<Envelope<T>>(&body);
        if status == StatusCode::TOO_MANY_REQUESTS
            || envelope
                .as_ref()
                .is_ok_and(|reply| reply.error_code == Some(429))
        {
            let delay = envelope
                .ok()
                .and_then(|reply| reply.parameters)
                .and_then(|parameters| parameters.retry_after);
            return Err(Error::RateLimited(Duration::from_secs(
                delay.unwrap_or(1).clamp(1, 60),
            )));
        }
        let envelope = envelope.map_err(|_| Error::BadResponse)?;
        if !envelope.ok {
            return Err(Error::Rejected);
        }
        envelope.result.ok_or(Error::BadResponse)
    }
}

/// Authority required before a provider operation, including each safe retry.
pub(crate) trait Authority: Sync {
    fn check(&self) -> impl Future<Output = Result<(), Error>> + Send;
}

/// A provider cursor is committed together with the canonical journal. An
/// implementation must fence stale cursors and recheck the same configuration
/// and authority inside the transaction that persists the observation.
pub(crate) trait Journal: Authority {
    /// An empty poll still needs a post-network authority check. The live
    /// journal can record recovery in that same transaction.
    fn idle(&self) -> impl Future<Output = Result<(), Error>> + Send {
        self.check()
    }

    fn commit(
        &self,
        expected_offset: Option<i64>,
        next_offset: i64,
        input: Option<Incoming>,
    ) -> impl Future<Output = Result<(), Error>> + Send;
}

/// One polling step, with an explicit caller-supplied clock and already
/// committed cursor. On error the caller reloads the durable cursor.
pub(crate) async fn poll_once<J: Journal>(
    api: &BotApi,
    journal: &J,
    bot: &BotIdentity,
    policy: &Policy,
    mut cursor: Option<i64>,
    timeout: u64,
    now: impl FnOnce() -> i64 + Send,
) -> Result<Option<i64>, Error> {
    if !bot.verified_bot() || !(1..=50).contains(&timeout) || cursor.is_some_and(|value| value < 0)
    {
        return Err(Error::Configuration);
    }
    let mut updates = api.updates(journal, cursor, timeout).await?;
    updates.retain(|update| cursor.is_none_or(|value| update.update_id >= value));
    updates.sort_by_key(|update| update.update_id);
    updates.dedup_by_key(|update| update.update_id);
    if updates.is_empty() {
        journal.idle().await?;
        return Ok(cursor);
    }
    // Just like the reference listener, collect album parts from the first
    // unprocessed update, never from uncommitted last_update + 1.
    if updates.iter().any(Update::has_album) {
        let pending = updates.first().map(|first| first.update_id);
        let mut seen: BTreeSet<_> = updates.iter().map(|update| update.update_id).collect();
        for _ in 0..3 {
            tokio::time::sleep(Duration::from_millis(350)).await;
            let following = api.updates(journal, pending, 0).await?;
            let count = updates.len();
            updates.extend(following.into_iter().filter(|update| {
                pending.is_none_or(|value| update.update_id >= value)
                    && seen.insert(update.update_id)
            }));
            if updates.len() == count {
                break;
            }
        }
        updates.sort_by_key(|update| update.update_id);
    }
    journal.check().await?;
    let now = now();
    for batch in inbound::groups(&updates) {
        let Some(last) = batch.last() else { continue };
        let next_offset = last.update_id + 1;
        let input = inbound::observe(batch, bot, policy, now);
        journal.commit(cursor, next_offset, input).await?;
        cursor = Some(next_offset);
    }
    Ok(cursor)
}

#[cfg(test)]
mod tests;

impl BotApi {
    /// Resolve file_id through the same authenticated and fenced Bot API as
    /// getMe. Never accept a host, token or URL from a journal attachment.
    pub(super) async fn download<J: Authority>(
        &self,
        journal: &J,
        file_id: &str,
        limit: u64,
    ) -> Option<reqwest::Response> {
        #[derive(Deserialize)]
        struct Media {
            file_path: String,
            file_size: Option<u64>,
        }
        let media: Media = self
            .retry(journal, "getFile", json!({"file_id":file_id}), 10)
            .await
            .ok()?;
        if media.file_size.is_some_and(|size| size > limit) {
            return None;
        }
        let endpoint = media_endpoint(&self.root, &media.file_path)?;
        journal.check().await.ok()?;
        self.http
            .get(endpoint)
            .timeout(Duration::from_secs(120))
            .send()
            .await
            .ok()
    }
}

fn media_endpoint(root: &Url, path: &str) -> Option<Url> {
    if path.contains(['\\', '?', ':', '#', '%'])
        || path.chars().any(char::is_control)
        || path.split('/').any(|part| matches!(part, "" | "." | ".."))
    {
        return None;
    }
    let mut endpoint = root.clone();
    let account = root.path_segments()?.next_back()?;
    endpoint
        .path_segments_mut()
        .ok()?
        .pop()
        .push("file")
        .push(account)
        .extend(path.split('/'));
    Some(endpoint)
}

#[test]
fn media_reference_cannot_leave_the_verified_bot_path() {
    let root = Url::parse("https://bot.example.invalid/bot1:synthetic").unwrap();
    let media = media_endpoint(&root, "photos/image.jpg").unwrap();
    assert_eq!(media.path(), "/file/bot1:synthetic/photos/image.jpg");
    for path in [
        "https://outside.invalid/file",
        "/absolute",
        "../private",
        "dir/%2e%2e/item",
        "a//b",
    ] {
        assert!(media_endpoint(&root, path).is_none());
    }
}
