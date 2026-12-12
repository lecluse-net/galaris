//! Bounded request/reply over PostgreSQL to the owner of the reverse socket.
//! No token or directory data is sent in plaintext on the shared database.
use base64::{Engine, engine::general_purpose::URL_SAFE};
use fernet::Fernet;
use serde_json::{Value, json};
use sqlx::postgres::PgListener;
use tokio::sync::{Semaphore, SemaphorePermit};
use uuid::Uuid;

use super::{AppState, Binding};
use crate::core::params::crypto::Encryption;

// Each listener occupies one pool slot. Match the four socket relay workers.
static READS: Semaphore = Semaphore::const_new(4);

pub(super) fn cipher(key: &Encryption) -> Option<Fernet> {
    let derived = key.authenticate(b"galaris-onebot-directory-v1", b"");
    Fernet::new(&URL_SAFE.encode(derived))
}

pub(super) struct Transport<'a> {
    account: &'a Binding,
    _permit: SemaphorePermit<'static>,
    listener: PgListener,
    cipher: Fernet,
    channel: String,
    remaining: usize,
}

impl<'a> Transport<'a> {
    pub(super) async fn open(state: &AppState, account: &'a Binding) -> Option<Self> {
        let permit = READS.acquire().await.ok()?;
        let cipher = cipher(state.encryption.as_deref()?)?;
        let channel = format!("onebot_reply_{}", Uuid::new_v4().simple());
        let mut listener = PgListener::connect_with(&state.pool).await.ok()?;
        listener.listen(&channel).await.ok()?;
        Some(Self { account, _permit: permit, listener, cipher, channel, remaining: 16 * 1024 * 1024 })
    }

    pub(super) async fn call(&mut self, action: &str, group: Option<&str>) -> Option<Value> {
        let nonce = Uuid::new_v4().simple().to_string();
        let request = json!({
            "nonce":nonce, "reply":self.channel, "action":action, "group":group,
            "connection":self.account.scope.connection_id,
            "service":self.account.scope.service_id, "agent":self.account.scope.agent_id,
            "platform":self.account.platform, "user":self.account.user,
            "binding":self.account.token_digest,
        });
        let sealed = self.cipher.encrypt(&serde_json::to_vec(&request).ok()?);
        if sealed.len() >= 8000 { return None; }
        sqlx::query("SELECT pg_notify('galaris_onebot_reads',$1)")
            .bind(sealed)
            .execute(&mut self.listener)
            .await.ok()?;
        let mut response = String::new();
        for index in 0..256 {
            let notice = self.listener.recv().await.ok()?;
            if notice.channel() != self.channel { return None; }
            let (position, rest) = notice.payload().split_once(':')?;
            let (total, chunk) = rest.split_once(':')?;
            let total = total.parse::<usize>().ok()?;
            if position.parse::<usize>().ok()? != index || total <= index || total > 256 {
                return None;
            }
            self.remaining = self.remaining.checked_sub(chunk.len())?;
            response.push_str(chunk);
            if index + 1 == total {
                let raw = self.cipher.decrypt(&response).ok()?;
                return parse_reply(&raw, &nonce);
            }
        }
        None
    }
}

pub(super) fn parse_reply(raw: &[u8], nonce: &str) -> Option<Value> {
    let mut reply: Value = serde_json::from_slice(raw).ok()?;
    if reply["nonce"] != nonce || reply["response"]["status"] != "ok"
        || !(reply["response"]["retcode"] == 0 || reply["response"]["retcode"] == "0")
    {
        return None;
    }
    Some(reply["response"]["data"].take())
}
