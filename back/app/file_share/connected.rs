//! Rebind connected file accounts before credential use. The final library query
//! checks the same stamp, URI routing and agent again after network I/O.
use super::media_console::{MediaBinding, MediaCheck, MediaObservation, probe_console_media};
use crate::core::params::crypto::Encryption;
use futures_util::{StreamExt, stream};
use sqlx::{FromRow, PgPool};
use std::collections::BTreeMap;
#[derive(FromRow)]
struct FileBinding {
    config: serde_json::Value,
    #[sqlx(flatten)]
    values: crate::app::connection::runtime::ConnectionValues,
}

pub(super) async fn account(
    db: &mut sqlx::PgConnection,
    agent: i32,
    connection_id: i32,
    service_code: &str,
    encryption: Option<&Encryption>,
) -> Result<Option<Transport>, sqlx::Error> {
    load_account(db, agent, connection_id, service_code, encryption, false).await
}

pub(super) async fn load_account(
    db: &mut sqlx::PgConnection,
    agent: i32,
    connection_id: i32,
    service_code: &str,
    encryption: Option<&Encryption>,
    diagnostic: bool,
) -> Result<Option<Transport>, sqlx::Error> {
    load_bound(
        db,
        Some(agent),
        connection_id,
        service_code,
        encryption,
        diagnostic,
    )
    .await
}

pub(super) async fn load_bound(
    db: &mut sqlx::PgConnection,
    agent: Option<i32>,
    connection_id: i32,
    service_code: &str,
    encryption: Option<&Encryption>,
    diagnostic: bool,
) -> Result<Option<Transport>, sqlx::Error> {
    let account = sqlx::query_as::<_, FileBinding>(
        "SELECT s.file_share_config AS config, s.connection_schema AS schema, s.global_params AS globals,
                COALESCE((SELECT jsonb_object_agg(p.param_name,p.param_value)
                          FROM public.connection_params p WHERE p.connection_id=c.id), '{}') AS locals
         FROM public.connections c JOIN public.services s ON s.id=c.service_id
         LEFT JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL
         WHERE c.id=$1 AND (c.active OR $4) AND (a.id=$2 OR ($2 IS NULL AND c.user_id IS NOT NULL)) AND s.code=$3
           AND s.file_share_config->>'service' IN ('nextcloud','affine','samba')",
    )
    .bind(connection_id)
    .bind(agent)
    .bind(service_code)
    .bind(diagnostic)
    .fetch_optional(db)
    .await?;
    Ok(account.and_then(|FileBinding { config, values }| {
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
            "nextcloud" => crate::bridge::nextcloud::WebDav::new(base, user, password)
                .map(Transport::Nextcloud),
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
                let key = encryption?.authenticate(b"galaris-affine-session-v1:", &binding);
                crate::bridge::affine::Blobs::new(base, user, password, key).map(Transport::Affine)
            }
            _ => None,
        }
    }))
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
    let sql = format!(
        "SELECT source.uri,dav.connection_id,dav.stamp
        FROM (SELECT uri,split_part(uri,'://',1) AS scheme FROM unnest($2::text[]) uri) source
        CROSS JOIN LATERAL ({} UNION ALL SELECT * FROM ({}) inbox
            WHERE split_part(source.uri,'/',8)='body.txt') dav",
        include_str!("connected_binding.sql"),
        include_str!("mail_binding.sql").replace("$5::boolean", "$3::boolean")
    );
    let live: BTreeMap<_, _> = sqlx::query_as::<_, (String, i32, String)>(&sql)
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
    let mut accounts = BTreeMap::new();
    let mut remote = Vec::new();
    let mut inbox = BTreeMap::new();
    for check in checks {
        if live.get(&check.uri) != Some(&check.binding) {
            continue;
        }
        let Some((scheme, path)) = check.uri.split_once("://") else {
            continue;
        };
        let id = check.binding.connection_id;
        if check.binding.stamp.starts_with("mail/") {
            if let Some(key) = encryption
                && !inbox.contains_key(&check.uri)
                && let Some(probe) =
                    crate::bridge::mail::indexed::prepare(&mut db, agent, id, &check.uri, key)
                        .await?
            {
                inbox.insert(check.uri.clone(), (check.binding.clone(), probe));
            }
            continue;
        }
        if let std::collections::btree_map::Entry::Vacant(slot) = accounts.entry(id) {
            slot.insert(
                account(&mut db, agent, id, scheme, encryption)
                    .await?
                    .map(std::sync::Arc::new),
            );
        }
        if let Some(Some(client)) = accounts.get(&id) {
            remote.push((
                client.clone(),
                path.to_owned(),
                check.uri.clone(),
                check.binding.clone(),
            ));
        }
    }
    db.commit().await?;
    let mut receipts = stream::iter(inbox)
        .map(|(uri, (binding, probe))| async move {
            let digest = probe.checksum().await;
            MediaObservation {
                uri,
                binding,
                decision: i16::from(digest.is_some()),
                digest,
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
    Samba(crate::bridge::samba::Client),
    Nextcloud(crate::bridge::nextcloud::WebDav),
    Affine(crate::bridge::affine::Blobs),
}

impl Transport {
    pub(super) async fn browse(
        &self,
        path: &str,
        list: bool,
    ) -> Result<Vec<crate::bridge::nextcloud::Entry>, axum::http::StatusCode> {
        match self {
            Self::Nextcloud(dav) => dav.browse(path, list).await,
            Self::Samba(client) => client.browse(path, list).await,
            Self::Affine(_) => Err(axum::http::StatusCode::UNPROCESSABLE_ENTITY),
        }
    }
    pub(super) async fn readable(&self, path: &str) -> Option<()> {
        match self {
            Self::Samba(client) => client.browse(path, false).await.ok().map(|_| ()),
            Self::Nextcloud(client) => client.readable(path).await,
            Self::Affine(client) => client.readable(path).await,
        }
    }
    async fn checksum(&self, path: &str) -> Option<String> {
        match self {
            Self::Samba(client) => client.checksum(path).await,
            Self::Nextcloud(client) => client.checksum(path).await,
            Self::Affine(_) => None,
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
    let sql = format!(
        "SELECT binding.* FROM (SELECT $2::text AS uri, $3::text AS scheme) source
         CROSS JOIN LATERAL ({}) binding",
        include_str!("connected_binding.sql").replace("/* metadata only */", ",'affine'")
    );
    let lookup = || {
        sqlx::query_as::<_, MediaBinding>(&sql)
            .bind(agent)
            .bind(uri)
            .bind(scheme)
    };
    let Some(binding) = lookup().fetch_optional(&mut **tx).await? else {
        return Ok(false);
    };
    let client = account(&mut **tx, agent, binding.connection_id, scheme, encryption)
        .await?
        .ok_or(Error::Unavailable)?;
    if lookup().fetch_optional(&mut **tx).await?.as_ref() != Some(&binding) {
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
                    && lookup().fetch_optional(&mut **tx).await?.as_ref() == Some(&binding),
            );
        }
        Transport::Nextcloud(dav) => dav.open(path).await,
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
        && lookup().fetch_optional(&mut **tx).await?.as_ref() == Some(&binding))
}
