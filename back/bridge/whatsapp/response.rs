//! Send a private WhatsApp reply against an admitted customer message.
//! Reserve each part durably before calling Graph. An ambiguous send is never retried.
use super::{archive, receive};
use crate::{
    app::{
        connection::messenger_account::messenger_values_in,
        messenger::{
            external_delivery::{self, Claim, DeliveryBatch, DeliveryError, Sent},
            external_ingress::Scope,
        },
    },
    core::{http::AppState, params::crypto::Encryption},
};
use reqwest::{Client, redirect::Policy};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

type Tx<'a> = Transaction<'a, Postgres>;
const DENIED: DeliveryError = DeliveryError::Revoked;

struct Account {
    request: archive::Request,
    proof: [u8; 32],
    template: Option<(String, String)>,
}

async fn account(
    tx: &mut Tx<'_>,
    scope: Scope,
    key: &Encryption,
    peer: &str,
    bot: &str,
) -> Result<Account, DeliveryError> {
    if scope.protocol != "whatsapp" {
        return Err(DENIED);
    }
    let verified = receive::allowed_values(tx, key, scope, bot, peer)
        .await
        .map_err(|_| DENIED)?
        .ok_or(DENIED)?;
    let request = archive::request(tx, key, scope, &verified).await?.ok_or(DENIED)?;
    if request.number != bot {
        return Err(DENIED);
    }
    let values = messenger_values_in(
        tx,
        scope.connection_id,
        scope.service_id,
        scope.agent_id,
        "whatsapp",
        &["template_name", "template_language"],
    )
    .await?
    .ok_or(DENIED)?;
    let value = |role| values.value(role, Some(key)).map_err(|_| DENIED);
    let language = value("template_language")?
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "en_US".into());
    let template = value("template_name")?
        .filter(|s| !s.trim().is_empty())
        .map(|name| (name, language));
    let proof = Sha256::digest(
        json!([
            request.identity.fingerprint,
            request.identity.endpoint.as_str(),
            peer,
            template
        ])
        .to_string(),
    )
    .into();
    Ok(Account {
        request,
        proof,
        template,
    })
}

pub(crate) async fn admitted_binding(
    tx: &mut Tx<'_>,
    scope: Scope,
    key: &Encryption,
    room: &str,
    sender: &str,
    bot: &str,
) -> Result<[u8; 32], DeliveryError> {
    if room != sender {
        return Err(DENIED);
    }
    Ok(account(tx, scope, key, sender, bot).await?.proof)
}

fn chunks(mut text: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    while let Some((cut, _)) = text.char_indices().nth(4096) {
        let first = &text[..cut];
        let split = first
            .rfind([' ', '\n'])
            .filter(|&i| first[..i].chars().count() >= 2048)
            .unwrap_or(cut);
        parts.push(&text[..split]);
        text = text[split..].trim_start();
    }
    if !text.is_empty() {
        parts.push(text)
    }
    parts
}

async fn post(mut request: archive::Request, payload: Value) -> Option<String> {
    let endpoint = &mut request.identity.endpoint;
    endpoint.set_query(None);
    endpoint.path_segments_mut().ok()?.push("messages");
    let response = Client::builder()
        .redirect(Policy::none())
        .no_proxy()
        .timeout(request.timeout)
        .build()
        .ok()?
        .post(endpoint.clone())
        .bearer_auth(request.token)
        .json(&payload)
        .send()
        .await
        .ok()?;
    let data = crate::app::messenger::remote::response_json(response).await?;
    let messages = data["messages"].as_array()?;
    let id = super::receive::message::identifier(&messages.first()?["id"])?;
    if messages.iter().any(|message| {
        message["message_status"] == "failed"
            || super::receive::message::identifier(&message["id"]).as_ref() != Some(&id)
    }) {
        return None;
    }
    Some(id)
}

pub(crate) async fn reply_to_admitted(
    state: &AppState,
    scope: Scope,
    source: Uuid,
    delivery: Uuid,
    text: &str,
    expected: [u8; 32],
) -> Result<Vec<Uuid>, DeliveryError> {
    let key = state.encryption.as_deref().ok_or(DENIED)?;
    let verified = archive::verify_archive(state, scope).await.ok_or(DENIED)?;
    let parts = chunks(text);
    let batch = DeliveryBatch::new(delivery, &parts)?;
    let mut sent = Vec::new();
    for (index, part) in parts.iter().enumerate() {
        let mut tx = state.pool.begin().await?;
        let anchor = external_delivery::resolve_anchor(&mut tx, scope, source).await?;
        let peer = anchor.sender_id();
        let bot = anchor.bot_id();
        let live = account(&mut tx, scope, key, peer, bot).await?;
        if anchor.room_id() != peer
            || live.proof != expected
            || !verified.matches(&live.request.identity)
        {
            return Err(DENIED);
        }
        let attempt =
            match external_delivery::claim(&mut tx, scope, &anchor, &batch, index as u32).await? {
                Claim::Sent(id) => {
                    sent.push(id);
                    tx.commit().await?;
                    continue;
                }
                Claim::Attempt(attempt) => attempt,
                Claim::NotSafeToRetry => return Err(DeliveryError::Conflict),
            };
        let recent = crate::app::messenger::external_ingress::whatsapp::recent_sender(
            &mut tx, scope, peer, bot,
        ).await?;
        let mut payload =
            json!({"messaging_product":"whatsapp","recipient_type":"individual"});
        if receive::message::scoped_id(peer) {
            payload["recipient"] = json!(peer);
        } else {
            payload["to"] = json!(peer);
        }
        if recent {
            payload["type"] = json!("text");
            payload["text"] = json!({"preview_url":false,"body":part});
            if index == 0 {
                payload["context"] = json!({"message_id":anchor.remote_id()});
            }
        } else {
            let (name, language) = live.template.ok_or(DENIED)?;
            payload["type"] = json!("template");
            payload["template"] = json!({"name":name,"language":{"code":language},"components":[
                {"type":"body","parameters":[{"type":"text","text":part}]}]});
        }
        tx.commit().await?;
        let remote = tokio::select! {
            biased;
            _=state.shutdown.cancelled()=>None,
            result=post(live.request,payload)=>result,
        };
        let mut tx = state.pool.begin().await?;
        let Some(remote) = remote else {
            external_delivery::mark_unknown(&mut tx, scope, &attempt).await?;
            tx.commit().await?;
            return Err(DeliveryError::Conflict);
        };
        if account(&mut tx, scope, key, peer, bot).await?.proof != expected {
            return Err(DENIED);
        }
        let id = external_delivery::finish(
            &mut tx,
            scope,
            &attempt,
            Sent {
                remote_id: &remote,
                observed_at: chrono::Utc::now(),
            },
        )
        .await?;
        tx.commit().await?;
        sent.push(id);
    }
    Ok(sent)
}
