//! Administrator catalogue: operator local mirrors and one signed remote series.

use std::{
    collections::{BTreeMap, HashSet, btree_map::Entry as MapEntry},
    fs::{self, OpenOptions},
    io::{ErrorKind, Read},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};

use galaris_database::{Error, PgConnection, query_scalar};

use crate::{
    admin::{CatalogueRevocations, Preview, Rejection, catalogue_preview},
    bundles::{MAX_UPLOAD_BYTES, VerifiedArchive, verify_bytes},
    document_projection::HostPolicy,
    manifest::{canonical_manifest, digest},
    remote_catalog::{Index, Release, Remote},
    service_projection,
};

const MAX_LOCAL_ARCHIVES: usize = 64;

struct Entry {
    code: String,
    version: String,
    preview: Preview,
}

pub struct Listing {
    local: Vec<Entry>,
    remote: Vec<Entry>,
    cached_revocations: HashSet<String>,
}

impl Listing {
    pub fn all_digests(&self) -> Vec<String> {
        self.local
            .iter()
            .chain(&self.remote)
            .map(|entry| entry.preview.digest.clone())
            .collect()
    }

    pub fn visible(self, registry_revocations: Vec<String>) -> Result<Vec<Preview>, Rejection> {
        let mut revoked = self.cached_revocations;
        revoked.extend(registry_revocations);
        let mut entries: BTreeMap<_, Preview> = BTreeMap::new();
        for entry in self.local {
            if revoked.contains(&entry.preview.digest) {
                continue;
            }
            match entries.entry((entry.code, entry.version)) {
                MapEntry::Vacant(slot) => {
                    slot.insert(entry.preview);
                }
                MapEntry::Occupied(slot) if slot.get().digest == entry.preview.digest => (),
                MapEntry::Occupied(_) => {
                    return Err(unavailable("two local archives share a release identity"));
                }
            }
        }
        for entry in self.remote {
            if !revoked.contains(&entry.preview.digest) {
                // A verified local mirror takes precedence over a remote release
                // with the same code and version, independent of file names.
                entries
                    .entry((entry.code, entry.version))
                    .or_insert(entry.preview);
            }
        }
        Ok(entries.into_values().collect())
    }
}

/** Persistent tombstones also bind mirrors if the remote source is removed. */
pub async fn registry_revocations(
    connection: &mut PgConnection,
    digests: Vec<String>,
) -> Result<Vec<String>, Error> {
    if digests.is_empty() {
        return Ok(Vec::new());
    }
    query_scalar(
        "SELECT DISTINCT digest FROM public.plugin_releases WHERE revoked AND digest = ANY($1)",
    )
    .bind(digests)
    .fetch_all(connection)
    .await
}

fn unavailable(reason: &'static str) -> Rejection {
    Rejection::Unavailable(reason)
}

fn candidates(directory: &Path) -> Result<Vec<PathBuf>, Rejection> {
    let rows = match fs::read_dir(directory) {
        Ok(rows) => rows,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(_) => return Err(unavailable("local catalogue directory is unreadable")),
    };
    let mut paths = Vec::new();
    for row in rows {
        let row = row.map_err(|_| unavailable("local catalogue directory entry is unreadable"))?;
        let path = row.path();
        if path.extension().is_none_or(|extension| extension != "zip") {
            continue;
        }
        match row.file_type() {
            Ok(kind) if kind.is_file() => {
                if paths.len() >= MAX_LOCAL_ARCHIVES {
                    return Err(unavailable("too many local catalogue archives"));
                }
                paths.push(path);
            }
            Ok(_) => (),
            Err(error) if error.kind() == ErrorKind::NotFound => (),
            Err(_) => {
                return Err(unavailable(
                    "local catalogue archive metadata is unreadable",
                ));
            }
        }
    }
    Ok(paths)
}

fn local_archive(
    path: &Path,
    policy: &HostPolicy,
) -> Result<Option<(VerifiedArchive, Vec<u8>)>, Rejection> {
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
        .open(path)
    {
        Ok(file) => file,
        Err(error)
            if error.kind() == ErrorKind::NotFound || error.raw_os_error() == Some(libc::ELOOP) =>
        {
            return Ok(None);
        }
        Err(_) => return Err(unavailable("local catalogue archive cannot be opened")),
    };
    if !file
        .metadata()
        .map_err(|_| unavailable("local catalogue archive metadata is unreadable"))?
        .is_file()
    {
        return Ok(None);
    }
    let mut bytes = Vec::new();
    file.take((MAX_UPLOAD_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|_| unavailable("local catalogue archive is unreadable"))?;
    Ok(verify_bytes(&bytes, &policy.publishers)
        .ok()
        .map(|verified| (verified, bytes)))
}

fn to_entry(
    policy: &HostPolicy,
    manifest: &crate::manifest::Manifest,
    digest: String,
    signer: String,
    services: bool,
) -> Result<Entry, Rejection> {
    let (code, version) = manifest.identity();
    Ok(Entry {
        code: code.to_owned(),
        version: version.to_owned(),
        preview: catalogue_preview(policy, manifest, digest, signer, false, services)?,
    })
}

fn is_revoked(index: Option<&Index>, digest: &str) -> bool {
    index.is_some_and(|index| index.revoked.iter().any(|revoked| revoked == digest))
}

fn matches(entry: &Release, current: &Release) -> bool {
    current.digest == entry.digest
        && current.signer == entry.signer
        && canonical_manifest(&entry.manifest)
            .is_ok_and(|manifest| canonical_manifest(&current.manifest).ok() == Some(manifest))
}

impl CatalogueRevocations {
    fn remote_catalogue(&self) -> Result<Option<Remote>, Rejection> {
        Remote::configure(&self.url, &self.key, &self.directory).map_err(unavailable)
    }

    pub async fn list(&self, policy: &HostPolicy) -> Result<Listing, Rejection> {
        let catalogue = self.clone();
        let policy = policy.clone();
        tokio::task::spawn_blocking(move || {
            let remote = catalogue.remote_catalogue()?;
            let mut local = Vec::new();
            for path in candidates(&catalogue.directory)? {
                if let Some((verified, _)) = local_archive(&path, &policy)? {
                    let services = service_projection::supports(&verified, &policy);
                    local.push(to_entry(
                        &policy,
                        &verified.parsed,
                        verified.digest,
                        verified.signer,
                        services,
                    )?);
                }
            }
            let index = remote
                .as_ref()
                .map(Remote::snapshot)
                .transpose()
                .map_err(unavailable)?
                .flatten();
            let mut cached_revocations = HashSet::new();
            let mut remote = Vec::new();
            if let Some(index) = index {
                if index.current() {
                    for entry in index.releases {
                        remote.push(to_entry(
                            &policy,
                            &entry.manifest,
                            entry.digest,
                            entry.signer,
                            false, // Remote manifests do not prove the Service YAML protocol.
                        )?);
                    }
                }
                cached_revocations.extend(index.revoked);
            }
            Ok(Listing {
                local,
                remote,
                cached_revocations,
            })
        })
        .await
        .map_err(|_| unavailable("catalogue listing did not complete"))?
    }

    pub async fn download(
        &self,
        policy: &HostPolicy,
        expected: String,
    ) -> Result<Option<Vec<u8>>, Rejection> {
        if !digest(&expected) {
            return Err(Rejection::Invalid("invalid_confirmation"));
        }
        let catalogue = self.clone();
        let policy = policy.clone();
        tokio::task::spawn_blocking(move || catalogue.find_archive(&policy, &expected))
            .await
            .map_err(|_| unavailable("catalogue archive lookup did not complete"))?
    }

    fn find_archive(
        &self,
        policy: &HostPolicy,
        expected: &str,
    ) -> Result<Option<Vec<u8>>, Rejection> {
        let remote = self.remote_catalogue()?;
        // A known signed revocation is terminal, even offline or after expiry.
        // No index or archive request for an already-ineligible digest.
        if let Some(remote) = &remote
            && is_revoked(remote.watermark().map_err(unavailable)?.as_ref(), expected)
        {
            return Ok(None);
        }
        let index = remote
            .as_ref()
            .map(Remote::snapshot)
            .transpose()
            .map_err(unavailable)?
            .flatten();
        if is_revoked(index.as_ref(), expected) {
            return Ok(None);
        }
        for path in candidates(&self.directory)? {
            if let Some((verified, content)) = local_archive(&path, policy)?
                && verified.digest == expected
            {
                // A concurrent authorized refresh may have advanced the series
                // while the local file was being verified.
                if let Some(remote) = &remote
                    && is_revoked(remote.watermark().map_err(unavailable)?.as_ref(), expected)
                {
                    return Ok(None);
                }
                return Ok(Some(content));
            }
        }
        let Some((remote, index)) = remote.zip(index) else {
            return Ok(None);
        };
        let Some(entry) = index
            .current()
            .then(|| index.releases.iter().find(|entry| entry.digest == expected))
            .flatten()
        else {
            return Ok(None);
        };
        let summary = catalogue_preview(
            policy,
            &entry.manifest,
            entry.digest.clone(),
            entry.signer.clone(),
            false,
            false,
        )?;
        if summary.compatibility == "untrusted_publisher" {
            return Err(unavailable("catalogue archive publisher is not trusted"));
        }
        let archive = remote.archive(expected).map_err(unavailable)?;
        let bytes = verify_bytes(&archive, &policy.publishers)
            .map_err(|_| unavailable("catalogue archive signature is invalid"))?;
        let declared = canonical_manifest(&entry.manifest).map_err(unavailable)?;
        if bytes.digest != entry.digest
            || bytes.signer != entry.signer
            || canonical_manifest(&bytes.parsed).ok() != Some(declared)
        {
            return Err(unavailable(
                "catalogue archive differs from the signed release declaration",
            ));
        }
        let latest = remote.snapshot().map_err(unavailable)?;
        Ok(latest
            .filter(|latest| {
                latest.current()
                    && !is_revoked(Some(latest), expected)
                    && latest
                        .releases
                        .iter()
                        .any(|current| matches(entry, current))
            })
            .map(|_| archive))
    }
}
