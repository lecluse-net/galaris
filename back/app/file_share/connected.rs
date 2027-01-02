//! Rebind connected file accounts before credential use. The final library query
//! checks the same stamp, URI routing and agent again after network I/O.
use super::media_console::{MediaBinding, MediaCheck, MediaObservation, probe_console_media};
use crate::{app::connection::runtime::{self, ProtocolValues}, core::crypto::Encryption};
use futures_util::{StreamExt, stream};
use sqlx::{PgConnection, PgPool};
use std::{collections::BTreeMap, sync::{Arc, LazyLock}};

fn lookup_sql(with_account: bool) -> String {
    let mut route = include_str!(concat!(env!("OUT_DIR"), "/connected_binding.sql"))
        .replace("/* metadata only */", ",'affine'")
        .replace("/* signed protocols */", "OR strpos(s.file_share_config->>'service', '.')>0")
        .replace("/* connection values */", ",s.file_share_config->>'service' AS protocol /* connection values */");
    if with_account {
        route = route
            .replace("/* connection values */", &format!(", {}", runtime::FILE_PROTOCOL_VALUES_SQL))
            .replace("/* active agent */", "JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL");
    }
    format!("SELECT binding.* FROM (SELECT $2::text AS uri,split_part($2,'://',1) AS scheme) source
             CROSS JOIN LATERAL ({route}) binding")
}

pub(super) async fn binding(
    db: &mut PgConnection,
    agent: i32,
    uri: &str,
) -> Result<Option<MediaBinding>, sqlx::Error> {
    static LOOKUP: LazyLock<String> = LazyLock::new(|| lookup_sql(false));
    use sqlx::{FromRow, Row};
    let Some(row) = sqlx::query(LOOKUP.as_str()).bind(agent).bind(uri).fetch_optional(&mut *db).await? else { return Ok(None); };
    let protocol: String = row.try_get("protocol")?;
    if protocol.contains('.') && crate::app::plugin::file_names(db, &protocol).await?.is_none() { return Ok(None); }
    Ok(Some(MediaBinding::from_row(&row)?))
}

/// The credential snapshot must be the one covered by the binding stamp.
/// A stale catalogue entry must never open a transport for another account.
pub(super) async fn bound_account(
    db: &mut PgConnection,
    agent: i32,
    uri: &str,
    expected: Option<(i32, &str)>,
    encryption: Option<&Encryption>,
) -> Result<Option<(MediaBinding, Transport)>, sqlx::Error> {
    use sqlx::FromRow;
    static LOOKUP: LazyLock<String> = LazyLock::new(|| lookup_sql(true));
    let Some((scheme, _)) = uri.split_once("://") else { return Ok(None) };
    let Some(row) = sqlx::query(LOOKUP.as_str()).bind(agent).bind(uri).fetch_optional(&mut *db).await? else {
        return Ok(None);
    };
    let binding = MediaBinding::from_row(&row)?;
    if expected.is_some_and(|(id, stamp)| id != binding.connection_id || stamp != binding.stamp) {
        return Ok(None);
    }
    let values = ProtocolValues::from_row(&row)?;
    Ok(active_transport(db, values, Some(agent), binding.connection_id, scheme, encryption).await?
        .map(|client| (binding, client)))
}

/// Bind both locators to the same live account. Operation support comes
/// from the resource descriptor and transport.
pub(super) async fn writable(
    db: &mut PgConnection,
    agent: i32,
    current: &MediaBinding,
    uri: &str,
    target: Option<&str>,
) -> Result<bool, sqlx::Error> {
    if !runtime::lock_file_account(db, agent, current.connection_id).await? {
        return Ok(false);
    }
    for locator in std::iter::once(uri).chain(target.filter(|target| *target != uri)) {
        if binding(db, agent, locator).await?.as_ref() != Some(current) {
            return Ok(false);
        }
    }
    Ok(true)
}

pub(super) async fn account(
    db: &mut sqlx::PgConnection,
    agent: i32,
    connection_id: i32,
    service_code: &str,
    encryption: Option<&Encryption>,
) -> Result<Option<Transport>, sqlx::Error> {
    let account = runtime::file_share_values(db, agent, connection_id, service_code).await?;
    Ok(account.and_then(|values| transport(values, Some(agent), connection_id, service_code, encryption)))
}

/// Share only within a single page whose live bindings have already been
/// checked in this repeatable-read snapshot. Never retain credentials.
pub(super) async fn accounts(
    db: &mut PgConnection,
    agent: i32,
    requested: BTreeMap<i32, &str>,
    encryption: Option<&Encryption>,
) -> Result<BTreeMap<i32, Arc<Transport>>, sqlx::Error> {
    let pairs: Vec<_> = requested.iter().map(|(&id, &code)| (id, code)).collect();
    let values = runtime::file_share_values_many(db, agent, &pairs).await?;
    Ok(values.into_iter().filter_map(|(id, values)| {
        let client = transport(values, Some(agent), id, requested.get(&id)?, encryption)?;
        Some((id, Arc::new(client)))
    }).collect())
}

pub(super) fn transport(
    ProtocolValues { config, values }: ProtocolValues,
    agent: Option<i32>,
    connection_id: i32,
    service_code: &str,
    encryption: Option<&Encryption>,
) -> Option<Transport> {
    let protocol = config["service"].as_str()?;
    let identity = if protocol == "affine" {
        "email"
    } else {
        "login"
    };
    let login = config["param_map"][identity].as_str()?;
    let secret = config["param_map"]["password"].as_str()?;
    if values.is_secret(login) || !values.is_secret(secret) {
        return None;
    }
    let user = values.effective_value(login, encryption).ok()??;
    let password = values.effective_value(secret, encryption).ok()??;
    let base = config["base_url"].as_str()?;
    match protocol {
        "samba" => {
            let encrypted = match config["param_map"]["encrypt"]
                .as_str()
                .filter(|s| !s.is_empty())
            {
                Some(name) if values.is_secret(name) => return None,
                Some(name) => match values.effective_value(name, encryption).ok()?.as_deref() {
                    Some(v) if v.eq_ignore_ascii_case("true") => true,
                    Some(v) if !v.is_empty() && !v.eq_ignore_ascii_case("false") => {
                        return None;
                    }
                    _ => false,
                },
                None => false,
            };
            crate::bridge::samba::Client::new(base, user, password, encrypted)
                .map(Transport::Samba)
        }
        #[cfg(webdav)]
        env!("WEB_DAV_PROTOCOL") => crate::bridge::webdav::WebDav::new(base, user, password)
            .map(Transport::WebDav),
        "affine" => {
            let binding = serde_json::to_vec(&(
                agent?,
                connection_id,
                service_code,
                base,
                &user,
                &password,
            ))
            .ok()?;
            let encryption = encryption?;
            let key = encryption.authenticate(b"galaris-affine-session-v1:", &binding);
            crate::bridge::affine::Blobs::new(base, user, password, key, encryption).map(Transport::Affine)
        }
        _ => None,
    }
}

pub(crate) async fn probe_remote_media(
    pool: &PgPool,
    encryption: Option<&Encryption>,
    agent: i32,
    mail: bool,
    checks: &[MediaCheck],
) -> Result<Vec<MediaObservation>, sqlx::Error> {
    let mut results = if checks.iter().any(|c| c.uri.starts_with("console://")) {
        probe_console_media(pool, encryption, agent, checks).await?
    } else {
        Vec::new()
    };
    let uris: Vec<_> = checks
        .iter()
        .filter(|c| !c.uri.starts_with("console://"))
        .map(|c| c.uri.as_str())
        .collect();
    if uris.is_empty() {
        return Ok(results);
    }
    let mut db = pool
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .await?;
    static CHECKS: LazyLock<String> = LazyLock::new(|| format!(
        "SELECT source.uri,dav.connection_id,dav.stamp
        FROM (SELECT uri,split_part(uri,'://',1) AS scheme FROM unnest($2::text[]) uri) source
        CROSS JOIN LATERAL ({} UNION ALL SELECT * FROM ({}) inbox
            WHERE split_part(source.uri,'/',8)='body.txt') dav",
        include_str!(concat!(env!("OUT_DIR"), "/connected_binding.sql")),
        include_str!("mail_binding.sql").replace("$5::boolean", "$3::boolean")
    ));
    let live: BTreeMap<_, _> = sqlx::query_as::<_, (String, i32, String)>(CHECKS.as_str())
        .bind(agent)
        .bind(&uris)
        .bind(mail)
        .fetch_all(&mut *db)
        .await?
        .into_iter()
        .map(|(uri, connection_id, stamp)| {
            (
                uri,
                MediaBinding {
                    connection_id,
                    stamp,
                },
            )
        })
        .collect();
    let mut requested = BTreeMap::new();
    let mut paths = Vec::new();
    let mut messages = Vec::new();
    for check in checks {
        if live.get(&check.uri) != Some(&check.binding) {
            continue;
        }
        let Some((scheme, path)) = check.uri.split_once("://") else { continue };
        let id = check.binding.connection_id;
        if check.binding.stamp.starts_with("mail/") {
            messages.push((id, check.uri.as_str()));
        } else {
            requested.insert(id, scheme);
            paths.push((id, path, check));
        }
    }
    let accounts = accounts(&mut db, agent, requested, encryption).await?;
    let inbox = if let Some(key) = encryption {
        crate::app::file_share::providers::mail::indexed::prepare_many(&mut db, agent, &messages, key).await?
    } else {
        BTreeMap::new()
    };
    db.commit().await?;
    let remote: Vec<_> = paths.into_iter().filter_map(|(id, path, check)| {
        Some((accounts.get(&id)?.clone(), path.to_owned(), check.uri.clone(), check.binding.clone()))
    }).collect();
    let inbox: Vec<_> = inbox.into_iter().filter_map(|((id, uri), probe)| {
        let binding = live.get(&uri).filter(|b| b.connection_id == id)?;
        Some((uri, binding.clone(), probe))
    }).collect();
    let mut receipts = stream::iter(inbox)
        .map(|(uri, binding, probe)| {
            async move {
                let digest = probe.checksum().await;
                MediaObservation {
                    uri,
                    binding,
                    decision: i16::from(digest.is_some()),
                    digest,
                }
            }
        })
        .buffer_unordered(4);
    while let Some(observation) = receipts.next().await {
        results.push(observation);
    }
    let mut observations = stream::iter(remote)
        .map(|(client, path, uri, binding)| async move {
            let digest = client.checksum(&path).await;
            MediaObservation {
                uri,
                binding,
                decision: i16::from(digest.is_some()),
                digest,
            }
        })
        .buffer_unordered(4);
    while let Some(observation) = observations.next().await {
        results.push(observation);
    }
    Ok(results)
}

pub(super) enum Transport {
    Plugin(super::plugin_files::Files),
    Samba(crate::bridge::samba::Client),
    #[cfg(webdav)]
    WebDav(crate::bridge::webdav::WebDav),
    Affine(crate::bridge::affine::Blobs),
}

mod operations;

impl From<crate::bridge::samba::Entry> for super::locator::Entry {
    fn from(entry: crate::bridge::samba::Entry) -> Self {
        Self {
            capabilities: super::locator::MUTABLE,
            path: entry.path,
            directory: entry.directory,
            size: entry.size,
            modified: entry.modified,
            mime: entry.mime,
            etag: entry.etag,
        }
    }
}

impl Transport {
    pub(super) async fn browse(
        &self,
        path: &str,
        list: bool,
    ) -> Result<Vec<crate::app::file_share::locator::Entry>, axum::http::StatusCode> {
        match self {
            Self::Plugin(files) => files.browse(path, list).await,
            #[cfg(webdav)]
            Self::WebDav(dav) => dav.browse(path, list).await.map(|items| items.into_iter().map(Into::into).collect()),
            Self::Samba(client) => client.browse(path, list).await.map(|items| items.into_iter().map(Into::into).collect()),
            Self::Affine(_) => Err(axum::http::StatusCode::UNPROCESSABLE_ENTITY),
        }
    }
    pub(super) async fn readable(&self, path: &str) -> Option<()> {
        match self {
            Self::Samba(client) => client.browse(path, false).await.ok().map(|_| ()),
            Self::Plugin(files) => files.browse(path, false).await.ok().map(|_| ()),
            #[cfg(webdav)]
            Self::WebDav(client) => client.readable(path).await,
            Self::Affine(client) => client.readable(path).await,
        }
    }
    async fn checksum(&self, path: &str) -> Option<String> {
        match self {
            Self::Samba(client) => client.checksum(path).await,
            #[cfg(webdav)]
            Self::WebDav(client) => client.checksum(path).await,
            Self::Affine(_) | Self::Plugin(_) => None,
        }
    }
}

/// Resolve a single active account in the agent's scope. Recheck the binding
/// before using credentials and after streaming, including any service edits.
pub(crate) async fn prove_connected_in(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    encryption: Option<&Encryption>,
    agent: i32,
    uri: &str,
    size: u64,
    digest: [u8; 32],
) -> Result<bool, super::console_proof::Error> {
    use super::console_proof::Error;
    use sha2::{Digest, Sha256};
    use subtle::ConstantTimeEq;

    let Some((scheme, path)) = uri.split_once("://") else {
        return Ok(false);
    };
    if path.is_empty() || path.ends_with('/') || uri.chars().any(char::is_control) {
        return Ok(false);
    }
    let Some(current) = binding(tx, agent, uri).await? else {
        return Ok(false);
    };
    let client = account(&mut **tx, agent, current.connection_id, scheme, encryption)
        .await?
        .ok_or(Error::Unavailable)?;
    if binding(tx, agent, uri).await?.as_ref() != Some(&current) {
        return Ok(false);
    }
    let mut response = match client {
        Transport::Samba(smb) => {
            let info = smb
                .browse(path, false)
                .await
                .ok()
                .and_then(|mut items| items.pop())
                .ok_or(Error::Unavailable)?;
            if info.directory || info.size != size {
                return Ok(false);
            }
            let actual = smb.checksum(path).await.ok_or(Error::Unavailable)?;
            return Ok(
                bool::from(actual.as_bytes().ct_eq(hex::encode(digest).as_bytes()))
                    && binding(tx, agent, uri).await?.as_ref() == Some(&current),
            );
        }
        Transport::Plugin(files) => files.open(path).await,
        #[cfg(webdav)]
        Transport::WebDav(dav) => dav.open(path).await,
        Transport::Affine(blobs) => blobs.open(path).await,
    }
    .ok_or(Error::Unavailable)?;
    if response.content_length().is_some_and(|n| n != size) {
        return Ok(false);
    }
    let mut left = size;
    let mut hash = Sha256::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| Error::Unavailable)? {
        let Some(remaining) = left.checked_sub(chunk.len() as u64) else {
            return Ok(false);
        };
        left = remaining;
        hash.update(chunk);
    }
    Ok(left == 0
        && bool::from(digest.as_slice().ct_eq(&hash.finalize()[..]))
        && binding(tx, agent, uri).await?.as_ref() == Some(&current))
}

pub(super) async fn active_transport(
    db: &mut PgConnection,
    values: ProtocolValues,
    agent: Option<i32>,
    id: i32,
    code: &str,
    encryption: Option<&Encryption>,
) -> Result<Option<Transport>, sqlx::Error> {
    if let Some(protocol) = values.config["service"].as_str().filter(|s| s.contains('.')) {
        let Some(names) = crate::app::plugin::file_names(db, protocol).await? else {
            return Ok(None);
        };
        return Ok(super::plugin_files::Files::new(values, names, encryption).map(Transport::Plugin));
    }
    Ok(transport(values,agent,id,code,encryption))
}

#[cfg(webdav)]
impl From<crate::bridge::webdav::Entry> for super::locator::Entry {
    fn from(entry: crate::bridge::webdav::Entry) -> Self {
        Self {
            capabilities: super::locator::MUTABLE,
            path: entry.path, directory: entry.directory, size: entry.size,
            modified: entry.modified, mime: entry.mime, etag: entry.etag,
        }
    }
}
