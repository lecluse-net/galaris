//! HTTPS delivery and the durable signature-checked remote catalogue watermark.

use std::{
    collections::HashSet,
    fs::{DirBuilder, File, OpenOptions},
    io::{BufRead, ErrorKind, Read, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

use chrono::{DateTime, Datelike, FixedOffset, TimeDelta, Timelike, Utc};
use galaris_runtime_protocol::{http_transport, receive};
use reqwest::{Client, Url, header};
use serde::{Deserialize, Serialize};

use crate::{
    bundles::MAX_UPLOAD_BYTES,
    manifest::{Manifest, digest},
    public_key, sha256, verify,
};

pub(super) const SIGNATURE_BYTES: usize = 64;
pub(super) const MAX_INDEX_BYTES: usize = 1024 * 1024;
pub(super) const MAX_RELEASES: usize = 128;
pub(super) const MAX_REVOCATIONS: usize = 2048;
const MAX_ENVELOPE_BYTES: usize = SIGNATURE_BYTES + MAX_INDEX_BYTES;

#[derive(Deserialize)]
struct Request {
    origin: String,
    #[serde(flatten)]
    action: Action,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Action {
    Snapshot { key: String, directory: PathBuf },
    FetchArchive { digest: String },
    ReadCache { key: String, directory: PathBuf },
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Index {
    pub(super) format_version: u32,
    pub(super) sequence: u64,
    pub(super) issued_at: DateTime<FixedOffset>,
    pub(super) expires_at: DateTime<FixedOffset>,
    pub(super) releases: Vec<Release>,
    pub(super) revoked: Vec<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Release {
    pub(super) manifest: Manifest,
    pub(super) digest: String,
    pub(super) signer: String,
}

impl Index {
    pub(super) fn current(&self) -> bool {
        let now = DateTime::<Utc>::from(SystemTime::now());
        self.issued_at <= now && now < self.expires_at
    }
}

/// The operator's one HTTPS origin, its verifier, and the same durable watermark
/// used by the legacy command. Constructing it performs no network I/O.
pub(super) struct Remote {
    location: Location,
    key: [u8; 32],
    cache: Cache,
}

impl Remote {
    pub(super) fn configure(
        origin: &str,
        signing_key: &str,
        directory: &Path,
    ) -> Result<Option<Self>, &'static str> {
        if origin.is_empty() && signing_key.is_empty() {
            return Ok(None);
        }
        let key = key(signing_key)?;
        let location = Location::new(origin)?;
        let cache = location.cache(directory, &key);
        Ok(Some(Self {
            location,
            key,
            cache,
        }))
    }

    pub(super) fn watermark(&self) -> Result<Option<Index>, &'static str> {
        if self.cache.directory(false)?.is_none() {
            return Ok(None);
        }
        Ok(self.cache.load(&self.key)?.map(|(index, _)| index))
    }

    pub(super) async fn read_watermark(&self) -> Result<Option<Index>, &'static str> {
        let cache = self.cache.clone();
        let key = self.key;
        tokio::task::spawn_blocking(move || {
            if cache.directory(false)?.is_none() {
                return Ok(None);
            }
            Ok(cache.load(&key)?.map(|(index, _)| index))
        })
        .await
        .map_err(|_| "catalogue watermark read did not complete")?
    }

    /// Network I/O is cancellable on service shutdown. Acceptance uses the
    /// same monotonic watermark, without blocking on another process's lock.
    pub(super) async fn refresh(&self, client: &Client) -> Result<Option<Index>, &'static str> {
        self.read_watermark().await?;
        let (current, envelope) = match fetch_index_async(client, &self.location, &self.key).await {
            Ok(source) => source,
            Err(_) => return self.read_watermark().await,
        };
        let cache = self.cache.clone();
        let key = self.key;
        tokio::task::spawn_blocking(move || {
            let accepted = cache.accept_locked(
                &key,
                current,
                envelope,
                || DateTime::<Utc>::from(SystemTime::now()).fixed_offset(),
                false,
            )?;
            accepted.map(|envelope| index(&envelope, &key)).transpose()
        })
        .await
        .map_err(|_| "catalogue watermark acceptance did not complete")?
    }

    pub(super) fn snapshot(&self) -> Result<Option<Index>, &'static str> {
        // A corrupt accepted watermark is not permission to start its signed
        // series over or to perform new external contacts.
        self.watermark()?;
        self.snapshot_envelope()?
            .map(|envelope| index(&envelope, &self.key))
            .transpose()
    }

    fn snapshot_envelope(&self) -> Result<Option<Vec<u8>>, &'static str> {
        match fetch_index(&self.location, &self.key) {
            Ok((current, envelope)) => self.cache.accept(&self.key, current, envelope, || {
                DateTime::<Utc>::from(SystemTime::now()).fixed_offset()
            }),
            Err(_) => self.cache.read(&self.key),
        }
    }

    pub(super) fn archive(&self, expected: &str) -> Result<Vec<u8>, &'static str> {
        fetch_archive(&self.location, expected)
    }
}

fn index(envelope: &[u8], key: &[u8; 32]) -> Result<Index, &'static str> {
    let (signature, body) = split_envelope(envelope)?;
    verify(key, body, signature).map_err(|_| "invalid catalogue signature")?;
    parse_index(body)
}

pub(super) fn parse_index(body: &[u8]) -> Result<Index, &'static str> {
    let index: Index = serde_json::from_slice(body).map_err(|_| "invalid catalogue index")?;
    if index.format_version != 1
        || !(1..=(1 << 53) - 1).contains(&index.sequence)
        || [index.issued_at, index.expires_at].iter().any(|instant| {
            !(1..=9999).contains(&instant.year()) || instant.nanosecond() >= 1_000_000_000
        })
        || index.issued_at >= index.expires_at
        || index.expires_at.signed_duration_since(index.issued_at) > TimeDelta::days(7)
        || index.releases.len() > MAX_RELEASES
        || index.revoked.len() > MAX_REVOCATIONS
    {
        return Err("invalid catalogue index bounds");
    }
    let mut identities = HashSet::new();
    let mut digests = HashSet::new();
    for release in &index.releases {
        if !digest(&release.digest)
            || !digest(&release.signer)
            || release.manifest.declared_files().is_err()
            || !identities.insert(release.manifest.identity())
            || !digests.insert(&release.digest)
        {
            return Err("invalid or duplicate catalogue release");
        }
    }
    let mut revoked = HashSet::new();
    if !index
        .revoked
        .iter()
        .all(|value| digest(value) && revoked.insert(value))
    {
        return Err("invalid or duplicate catalogue revocation");
    }
    Ok(index)
}

pub(super) fn split_envelope(envelope: &[u8]) -> Result<(&[u8], &[u8]), &'static str> {
    if !(SIGNATURE_BYTES + 1..=MAX_ENVELOPE_BYTES).contains(&envelope.len()) {
        return Err("invalid signed plugin catalogue size");
    }
    Ok(envelope.split_at(SIGNATURE_BYTES))
}

/// Read previously accepted signed revocations, including after index expiry.
pub(super) fn cached_revocations(
    origin: &str,
    signing_key: &str,
    directory: &Path,
) -> Result<Vec<String>, &'static str> {
    let location = Location::new(origin)?;
    let key = key(signing_key)?;
    let cache = location.cache(directory, &key);
    if cache.directory(false)?.is_none() {
        return Ok(Vec::new());
    }
    Ok(cache
        .load(&key)?
        .map_or_else(Vec::new, |(index, _)| index.revoked))
}

struct Location {
    identity: String,
    url: Url,
}

impl Location {
    fn new(raw: &str) -> Result<Self, &'static str> {
        let identity = format!("{}/", raw.trim_end_matches('/'));
        let url = http_transport::endpoint(&identity)?;
        if url.scheme() != "https" || url.query().is_some() {
            return Err("the plugin catalogue requires an HTTPS origin without a query");
        }
        Ok(Self { identity, url })
    }

    fn asset(&self, segments: &[&str]) -> Result<Url, &'static str> {
        let mut url = self.url.clone();
        url.path_segments_mut()
            .map_err(|_| "invalid catalogue path")?
            .pop_if_empty()
            .extend(segments.iter().copied());
        Ok(url)
    }

    fn cache(&self, directory: &Path, key: &[u8; 32]) -> Cache {
        // Keep the on-disk identity compatible with accepted Python watermarks.
        let name = sha256(&[self.identity.as_bytes(), key].concat());
        Cache {
            root: directory.join(".remote"),
            name,
        }
    }
}

async fn fetch(client: &Client, url: Url, limit: usize) -> Result<Vec<u8>, &'static str> {
    let mut response = client
        .get(url)
        .header(header::ACCEPT_ENCODING, "identity")
        .send()
        .await
        .map_err(|_| "remote catalogue request failed")?;
    if !response.status().is_success()
        || !response
            .headers()
            .get_all(header::CONTENT_ENCODING)
            .iter()
            .all(|value| value.as_bytes().eq_ignore_ascii_case(b"identity"))
    {
        return Err("remote catalogue rejected the request or returned unsupported encoding");
    }
    if response
        .content_length()
        .is_some_and(|size| size > limit as u64)
    {
        return Err("remote catalogue response exceeds its size limit");
    }
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "remote catalogue response failed")?
    {
        if chunk.len() > limit - body.len() {
            return Err("remote catalogue response exceeds its size limit");
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

fn network<T>(
    task: impl AsyncFnOnce(Client) -> Result<T, &'static str>,
) -> Result<T, &'static str> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| "could not initialize catalogue HTTP runtime")?;
    runtime.block_on(async { task(catalogue_client()?).await })
}

pub(super) fn catalogue_client() -> Result<Client, &'static str> {
    http_transport::client_builder()
        .https_only(true)
        .connect_timeout(Duration::from_secs(5))
        .read_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(12))
        .build()
        .map_err(|_| "could not initialize catalogue HTTP client")
}

#[derive(Clone)]
struct Cache {
    root: PathBuf,
    name: String,
}

impl Cache {
    fn directory(&self, create: bool) -> Result<Option<File>, &'static str> {
        if create {
            DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&self.root)
                .map_err(|_| "could not create catalogue cache directory")?;
        }
        match OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(&self.root)
        {
            Ok(directory) => Ok(Some(directory)),
            Err(error) if !create && error.kind() == ErrorKind::NotFound => Ok(None),
            Err(_) => Err("invalid catalogue cache directory"),
        }
    }

    fn load(&self, key: &[u8; 32]) -> Result<Option<(Index, Vec<u8>)>, &'static str> {
        let file = match OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(self.root.join(&self.name))
        {
            Ok(file) => file,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err("could not open catalogue watermark"),
        };
        regular(&file)?;
        let mut bytes = vec![];
        file.take((MAX_ENVELOPE_BYTES + 1) as u64)
            .read_to_end(&mut bytes)
            .map_err(|_| "could not read catalogue watermark")?;
        Ok(Some((index(&bytes, key)?, bytes)))
    }

    fn read(&self, key: &[u8; 32]) -> Result<Option<Vec<u8>>, &'static str> {
        if self.directory(false)?.is_none() {
            return Ok(None);
        }
        Ok(self.load(key)?.map(|(_, envelope)| envelope))
    }

    fn accept(
        &self,
        key: &[u8; 32],
        current: Index,
        candidate: Vec<u8>,
        clock: impl FnOnce() -> DateTime<FixedOffset>,
    ) -> Result<Option<Vec<u8>>, &'static str> {
        self.accept_locked(key, current, candidate, clock, true)
    }

    fn accept_locked(
        &self,
        key: &[u8; 32],
        current: Index,
        candidate: Vec<u8>,
        clock: impl FnOnce() -> DateTime<FixedOffset>,
        wait: bool,
    ) -> Result<Option<Vec<u8>>, &'static str> {
        let directory = self
            .directory(true)?
            .ok_or("missing catalogue cache directory")?;
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(self.root.join(format!("{}.lock", self.name)))
            .map_err(|_| "could not open catalogue cache lock")?;
        regular(&lock)?;
        if wait {
            lock.lock().map_err(|_| "could not lock catalogue cache")?;
        } else {
            lock.try_lock()
                .map_err(|_| "could not lock catalogue cache")?;
        }
        let previous = self.load(key)?;
        let now = clock();
        if now < current.issued_at
            || now >= current.expires_at
            || previous.as_ref().is_some_and(|(previous, _)| {
                current.sequence <= previous.sequence
                    || previous
                        .revoked
                        .iter()
                        .any(|digest| !current.revoked.contains(digest))
            })
        {
            return Ok(previous.map(|(_, envelope)| envelope));
        }
        let mut temporary = tempfile::Builder::new()
            .prefix(".index-")
            .tempfile_in(&self.root)
            .map_err(|_| "could not stage catalogue watermark")?;
        temporary
            .write_all(&candidate)
            .and_then(|()| temporary.as_file().sync_all())
            .map_err(|_| "could not write catalogue watermark")?;
        temporary
            .persist(self.root.join(&self.name))
            .map_err(|_| "could not publish catalogue watermark")?;
        directory
            .sync_all()
            .map_err(|_| "could not synchronize catalogue cache directory")?;
        Ok(Some(candidate))
    }
}

fn regular(file: &File) -> Result<(), &'static str> {
    if file.metadata().is_ok_and(|metadata| metadata.is_file()) {
        Ok(())
    } else {
        Err("catalogue cache requires a regular file")
    }
}

fn key(value: &str) -> Result<[u8; 32], &'static str> {
    public_key(value).ok_or("invalid catalogue public key")
}

fn fetch_index(location: &Location, key: &[u8; 32]) -> Result<(Index, Vec<u8>), &'static str> {
    network(async |client| fetch_index_async(&client, location, key).await)
}

async fn fetch_index_async(
    client: &Client,
    location: &Location,
    key: &[u8; 32],
) -> Result<(Index, Vec<u8>), &'static str> {
    let mut envelope = fetch(client, location.asset(&["index.sig"])?, SIGNATURE_BYTES).await?;
    if envelope.len() != SIGNATURE_BYTES {
        return Err("invalid catalogue signature length");
    }
    envelope.extend(fetch(client, location.asset(&["index.json"])?, MAX_INDEX_BYTES).await?);
    Ok((index(&envelope, key)?, envelope))
}

fn fetch_archive(location: &Location, expected: &str) -> Result<Vec<u8>, &'static str> {
    if !digest(expected) {
        return Err("invalid catalogue archive digest");
    }
    network(async |client| {
        let path = format!("{expected}.zip");
        let body = fetch(
            &client,
            location.asset(&["archives", &path])?,
            MAX_UPLOAD_BYTES,
        )
        .await?;
        if sha256(&body) != expected {
            return Err("remote archive differs from the signed catalogue digest");
        }
        Ok(body)
    })
}

pub fn run(input: &mut impl BufRead, output: &mut impl Write) -> Result<(), &'static str> {
    let request: Request =
        serde_json::from_value(receive(input)?).map_err(|_| "invalid remote catalogue request")?;
    let location = Location::new(&request.origin)?;
    let result = match request.action {
        Action::Snapshot {
            key: value,
            directory,
        } => {
            let key = key(&value)?;
            let cache = location.cache(&directory, &key);
            Remote {
                location,
                cache,
                key,
            }
            .snapshot_envelope()?
        }
        Action::FetchArchive { digest: expected } => Some(fetch_archive(&location, &expected)?),
        Action::ReadCache {
            key: value,
            directory,
        } => {
            let key = key(&value)?;
            location.cache(&directory, &key).read(&key)?
        }
    };
    if let Some(bytes) = result {
        output
            .write_all(&bytes)
            .map_err(|_| "could not return remote catalogue data")?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::{Ed25519KeyPair, KeyPair};
    use std::{sync::Barrier, thread};

    fn signed_index(key: &Ed25519KeyPair, sequence: u32) -> Vec<u8> {
        let body = serde_json::to_vec(&serde_json::json!({
            "format_version": 1,
            "sequence": sequence,
            "issued_at": "2026-01-01T00:00:00Z",
            "expires_at": "2026-01-02T00:00:00Z",
            "revoked": ["a".repeat(64)],
            "releases": []
        }))
        .unwrap();
        [key.sign(&body).as_ref(), body.as_slice()].concat()
    }

    #[test]
    fn concurrent_publications_leave_the_highest_accepted_sequence() {
        let directory = tempfile::tempdir().unwrap();
        let location = Location::new("https://catalogue.example.test/plugins").unwrap();
        let signer = Ed25519KeyPair::from_seed_unchecked(&[7; 32]).unwrap();
        let key = signer.public_key().as_ref().try_into().unwrap();
        let cache = location.cache(directory.path(), &key);
        let now = "2026-01-01T12:00:00Z".parse().unwrap();
        let barrier = Barrier::new(2);
        thread::scope(|scope| {
            for sequence in [1, 2] {
                let candidate = signed_index(&signer, sequence);
                let cache = &cache;
                let barrier = &barrier;
                scope.spawn(move || {
                    barrier.wait();
                    let current = index(&candidate, &key).unwrap();
                    cache.accept(&key, current, candidate, || now).unwrap();
                });
            }
        });
        let (index, envelope) = cache.load(&key).unwrap().unwrap();
        assert_eq!(index.sequence, 2);
        assert_eq!(envelope, signed_index(&signer, 2));
    }
}
