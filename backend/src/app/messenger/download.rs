//! Materialize an external attachment into an anonymous, bounded file. File
//! Share owns caller authorization. Messenger binds the opaque URI to the
//! original journal and account before opening the stream and before returning it.
use super::{external_ingress::Scope, remote};
use crate::{
    bridge::{matrix, nextcloud, telegram, whatsapp},
    core::http::AppState,
};
use sqlx::{Postgres, Transaction};
use std::time::Duration;
use tokio::{
    fs::File,
    io::{AsyncSeekExt, AsyncWriteExt},
};
use uuid::Uuid;

#[derive(sqlx::FromRow, PartialEq)]
struct Attachment {
    service_id: i32,
    protocol: String,
    external_identifier: Option<String>,
    remote_url: Option<String>,
    size_bytes: Option<i64>,
    max_mb: Option<String>,
}

impl Attachment {
    fn limit(&self, requested: u64) -> Option<u64> {
        let provider = match self.protocol.as_str() {
            "telegram" => 20_000_000,
            "matrix" | "whatsapp" => 100_000_000,
            "nextcloud_talk" => requested,
            _ => return None,
        };
        let configured = self
            .max_mb
            .as_deref()
            .unwrap_or("1000")
            .parse::<u64>()
            .ok()?;
        if !(1..=1000).contains(&configured) {
            return None;
        }
        let limit = requested.min(provider).min(configured * 1_000_000);
        if limit == 0
            || self
                .size_bytes
                .is_some_and(|size| size < 0 || size as u64 > limit)
        {
            return None;
        }
        Some(limit)
    }
}

async fn resolve(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    connection: i32,
    uri: &str,
) -> Result<Option<Attachment>, sqlx::Error> {
    let Some(file) = uri
        .rsplit('/')
        .next()
        .and_then(|id| Uuid::parse_str(id).ok())
    else {
        return Ok(None);
    };
    let sql = include_str!("download.sql")
        .replace("/* evidence */", super::conversation_evidence_part_sql());
    sqlx::query_as(&sql)
        .bind(agent)
        .bind(connection)
        .bind(uri)
        .bind(file)
        .fetch_optional(&mut **tx)
        .await
}

enum Authority {
    Local(remote::Account),
    Telegram(telegram::live::archive::VerifiedArchive),
    WhatsApp(whatsapp::archive::VerifiedArchive),
}

async fn open(
    state: &AppState,
    agent: i32,
    connection: i32,
    item: &Attachment,
    limit: u64,
) -> Option<(Authority, reqwest::Response)> {
    let protocol = match item.protocol.as_str() {
        "matrix" => "matrix",
        "nextcloud_talk" => "nextcloud_talk",
        "telegram" => "telegram",
        "whatsapp" => "whatsapp",
        _ => return None,
    };
    let scope = Scope {
        connection_id: connection,
        agent_id: agent,
        service_id: item.service_id,
        protocol,
    };
    let id = item
        .external_identifier
        .as_deref()
        .filter(|v| !v.is_empty());
    let location = item.remote_url.as_deref().filter(|v| !v.is_empty());
    match protocol {
        "telegram" => telegram::live::archive::download(state, scope, id?, limit)
            .await
            .map(|(proof, body)| (Authority::Telegram(proof), body)),
        "whatsapp" => whatsapp::archive::download(state, scope, id?, limit)
            .await
            .map(|(proof, body)| (Authority::WhatsApp(proof), body)),
        _ => {
            let account = remote::Account::load(state, scope).await?;
            let response = if protocol == "matrix" {
                matrix::download(&account, location.or(id)?).await?
            } else {
                nextcloud::download(&account, id, location).await?
            };
            Some((Authority::Local(account), response))
        }
    }
}

async fn spool(mut response: reqwest::Response, limit: u64, size: Option<i64>) -> Option<File> {
    if response.status() != reqwest::StatusCode::OK
        || response.content_length().is_some_and(|n| n > limit)
    {
        return None;
    }
    let mut file = tokio::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .mode(0o600)
        .custom_flags(libc::O_TMPFILE)
        .open(std::env::temp_dir())
        .await
        .ok()?;
    let mut written = 0u64;
    while let Some(chunk) = response.chunk().await.ok()? {
        if chunk.len() as u64 > limit - written {
            return None;
        }
        file.write_all(&chunk).await.ok()?;
        written += chunk.len() as u64;
    }
    if size.is_some_and(|expected| u64::try_from(expected).ok() != Some(written)) {
        return None;
    }
    file.flush().await.ok()?;
    file.rewind().await.ok()?;
    Some(file)
}

pub(crate) async fn download_archive(
    state: &AppState,
    agent: i32,
    connection: i32,
    uri: &str,
    max_bytes: u64,
) -> Result<Option<File>, sqlx::Error> {
    let Some(key) = state.encryption.as_deref() else {
        return Ok(None);
    };
    let mut tx = state.pool.begin().await?;
    let Some(item) = resolve(&mut tx, agent, connection, uri).await? else {
        return Ok(None);
    };
    let Some(limit) = item.limit(max_bytes) else {
        return Ok(None);
    };
    tx.commit().await?;
    let transfer = async {
        let (proof, body) = open(state, agent, connection, &item, limit).await?;
        Some((proof, spool(body, limit, item.size_bytes).await?))
    };
    let (proof, file) = tokio::select! {
        _=state.shutdown.cancelled()=>return Ok(None),
        result=tokio::time::timeout(Duration::from_secs(120),transfer)=>match result{
            Ok(Some(result))=>result,
            _=>return Ok(None),
        }
    };
    let mut tx = state
        .pool
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ")
        .await?;
    let current = match proof {
        Authority::Local(account) => account.current(&mut tx).await,
        Authority::Telegram(account) => {
            account.current(&mut tx, agent, key).await? == Some(connection)
        }
        Authority::WhatsApp(account) => {
            account.current(&mut tx, agent, key).await? == Some(connection)
        }
    };
    if !current || resolve(&mut tx, agent, connection, uri).await?.as_ref() != Some(&item) {
        return Ok(None);
    }
    tx.commit().await?;
    Ok(Some(file))
}

#[cfg(test)]
mod tests;
