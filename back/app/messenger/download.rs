//! Materialize an external attachment into an anonymous, bounded file. File
//! Share owns caller authorization. Messenger binds the opaque URI to the
//! original journal and account before opening the stream and before returning it.
use super::{external_ingress::Scope, remote};
use crate::{
    app::messenger::adapters::{matrix, one_bot, telegram, whatsapp, Session},
    core::http::AppState,
};
use sqlx::{Postgres, Transaction};
use tokio::{
    fs::File,
    io::{AsyncSeekExt, AsyncWriteExt},
};
use uuid::Uuid;

#[derive(sqlx::FromRow, PartialEq, serde::Serialize)]
pub(crate) struct Attachment {
    connection_id: i32,
    pub(crate) mime: String,
    name: String,
    service_id: i32,
    protocol: String,
    account_stamp: String,
    provider_account: Option<String>,
    one_bot_account: Option<String>,
    external_identifier: Option<String>,
    remote_url: Option<String>,
    size_bytes: Option<i64>,
    max_mb: Option<String>,
}

#[derive(PartialEq, serde::Serialize)]
pub(crate) struct ArchiveSource<'a> {
    connection: i32,
    service: i32,
    protocol: &'a str,
    stamp: &'a str,
    #[serde(rename = "talk")] // Keep existing serialized source proofs valid.
    provider: Option<&'a str>,
    one_bot: Option<&'a str>,
    external: Option<&'a str>,
    location: Option<&'a str>,
}

impl Attachment {
    // The URI already binds the file UUID. Display metadata is not authority.
    pub(crate) fn source(&self) -> ArchiveSource<'_> {
        ArchiveSource {
            connection: self.connection_id,
            service: self.service_id,
            protocol: &self.protocol,
            stamp: &self.account_stamp,
            provider: self.provider_account.as_deref(),
            one_bot: self.one_bot_account.as_deref(),
            external: self.external_identifier.as_deref(),
            location: self.remote_url.as_deref(),
        }
    }

    fn limit(&self, requested: u64) -> Option<u64> {
        if !super::referrer::PROTOCOLS.contains(&self.protocol.as_str()) {
            return None;
        }
        let configured = self
            .max_mb
            .as_deref()
            .unwrap_or("1000")
            .parse::<u64>()
            .ok()?;
        if !(1..=1000).contains(&configured) {
            return None;
        }
        let limit = requested.min(configured * 1_000_000);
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

pub(crate) async fn resolve(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    connection: Option<i32>,
    uri: &str,
) -> Result<Option<Attachment>, sqlx::Error> {
    let Some(file) = uri
        .rsplit('/')
        .next()
        .and_then(|id| Uuid::parse_str(id).ok())
    else {
        return Ok(None);
    };
    let sql = include_str!(concat!(env!("OUT_DIR"), "/download.sql"))
        .replace("/* evidence */", super::conversation_evidence_part_sql());
    sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(agent)
        .bind(connection)
        .bind(uri)
        .bind(file)
        .fetch_optional(&mut **tx)
        .await
}

enum Authority {
    OneBot(Box<dyn Session>),
    Local(remote::Account),
    Telegram(telegram::Proof),
    WhatsApp(whatsapp::Proof),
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
        #[cfg(room_polling)]
        env!("ROOM_PROTOCOL") => env!("ROOM_PROTOCOL"),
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
        "telegram" => telegram::download(state, scope, id?, limit)
            .await
            .map(|(proof, body)| (Authority::Telegram(proof), body)),
        "whatsapp" => whatsapp::download(state, scope, id?, limit)
            .await
            .map(|(proof, body)| (Authority::WhatsApp(proof), body)),
        _ => {
            let account = remote::Account::load(state, scope).await?;
            let response = if protocol == "matrix" {
                matrix::download(&account, location.or(id)?).await?
            } else {
                #[cfg(not(room_polling))]
                return None;
                #[cfg(room_polling)]
                {
                if !crate::bridge::room_polling::talk::archive_matches(
                    item.provider_account.as_deref(),
                    &account.base,
                    &account.value("login")?,
                ) {
                    return None;
                }
                crate::bridge::room_polling::download(&account, id, location).await?
                }
            };
            Some((Authority::Local(account), response))
        }
    }
}

async fn temporary_file() -> Option<File> {
    tokio::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .mode(0o600)
        .custom_flags(libc::O_TMPFILE)
        .open(std::env::temp_dir())
        .await
        .ok()
}

async fn spool(mut response: reqwest::Response, limit: u64, size: Option<i64>) -> Option<File> {
    if response.status() != reqwest::StatusCode::OK
        || response.content_length().is_some_and(|n| n > limit)
    {
        return None;
    }
    let mut file = temporary_file().await?;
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
    download(state, agent, Some(connection), uri, max_bytes, None).await
}

impl Attachment {
    pub(crate) async fn describe(
        &self,
        state: &AppState,
        agent: i32,
        uri: &str,
    ) -> Result<Option<serde_json::Value>, sqlx::Error> {
        let mut verified = Vec::new();
        if matches!(self.protocol.as_str(), "telegram" | "whatsapp") {
            let Some(proof) = super::verify_archive(
                state,
                agent,
                self.connection_id,
                self.service_id,
                &self.protocol,
            )
            .await
            else {
                return Ok(None);
            };
            verified.push(proof);
        }
        let mut tx = state
            .pool
            .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ")
            .await?;
        let Some(live) = resolve(&mut tx, agent, Some(self.connection_id), uri).await? else {
            return Ok(None);
        };
        if live.source() != self.source()
            || !super::check_archive(
                &mut tx,
                agent,
                self.connection_id,
                uri,
                state.encryption.as_deref(),
                &verified,
            )
            .await?
        {
            return Ok(None);
        }
        tx.commit().await?;
        Ok(Some(
            serde_json::json!({"uri":uri,"name":live.name,"media_type":live.mime,"size":live.size_bytes,
            "is_collection":false,"capabilities":["info","read"]}),
        ))
    }

    pub(crate) async fn read(
        &self,
        state: &AppState,
        agent: i32,
        uri: &str,
        limit: u64,
    ) -> Result<Option<File>, sqlx::Error> {
        download(
            state,
            agent,
            Some(self.connection_id),
            uri,
            limit,
            Some(self),
        )
        .await
    }
}

async fn download(
    state: &AppState,
    agent: i32,
    connection: Option<i32>,
    uri: &str,
    max_bytes: u64,
    expected: Option<&Attachment>,
) -> Result<Option<File>, sqlx::Error> {
    let Some(key) = state.encryption.as_deref() else {
        return Ok(None);
    };
    let mut tx = state.pool.begin().await?;
    let Some(item) = resolve(&mut tx, agent, connection, uri).await? else {
        return Ok(None);
    };
    if expected.is_some_and(|snapshot| snapshot.source() != item.source()) {
        return Ok(None);
    }
    let connection = item.connection_id;
    let Some(limit) = item.limit(max_bytes) else {
        return Ok(None);
    };
    tx.commit().await?;
    let transfer = async {
        if item.protocol == "one_bot" {
            let scope = Scope {
                connection_id: connection,
                agent_id: agent,
                service_id: item.service_id,
                protocol: "one_bot",
            };
            let (proof, bytes) = one_bot::download(
                state,
                scope,
                item.one_bot_account.as_deref()?,
                item.external_identifier.as_deref()?,
                limit,
            )
            .await?;
            if item
                .size_bytes
                .is_some_and(|size| size != bytes.len() as i64)
            {
                return None;
            }
            let mut file = temporary_file().await?;
            file.write_all(&bytes).await.ok()?;
            file.flush().await.ok()?;
            file.rewind().await.ok()?;
            return Some((Authority::OneBot(proof), file));
        }
        let (proof, body) = open(state, agent, connection, &item, limit).await?;
        Some((proof, spool(body, limit, item.size_bytes).await?))
    };
    let (proof, file) = tokio::select! {
        _=state.shutdown.cancelled()=>return Ok(None),
        result = transfer => match result {
            Some(result) => result,
            _=>return Ok(None),
        }
    };
    let mut tx = state
        .pool
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ")
        .await?;
    let current = match proof {
        Authority::OneBot(proof) => proof.current(&mut tx, key).await,
        Authority::Local(account) => account.current(&mut tx).await,
        Authority::Telegram(account) => {
            telegram::current_many(&mut tx, agent, key, &[&account]).await?.pop() == Some(connection)
        }
        Authority::WhatsApp(account) => {
            whatsapp::current_many(&mut tx, agent, key, &[&account]).await?.pop() == Some(connection)
        }
    };
    let Some(live) = resolve(&mut tx, agent, Some(connection), uri).await? else {
        return Ok(None);
    };
    let written = file.metadata().await.map_err(sqlx::Error::Io)?.len();
    if !current
        || live.source() != item.source()
        || live.limit(max_bytes).is_none_or(|limit| written > limit)
        || live.size_bytes.is_some_and(|size| size as u64 != written)
    {
        return Ok(None);
    }
    tx.commit().await?;
    Ok(Some(file))
}

#[cfg(test)]
#[path = "tests/download/mod.rs"]
mod tests;
