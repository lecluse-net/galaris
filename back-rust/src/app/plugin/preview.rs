//! Evaluate a verified archive against the live Python execution host. During
//! coexistence the standalone Rust provider format must not reach that loader.

use std::{
    collections::BTreeMap,
    fs::{self, OpenOptions, TryLockError},
    io::Read,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::Path,
    sync::{Arc, OnceLock},
};

use serde::Deserialize;

use super::{
    archive::{InvalidArchive, VerifiedArchive},
    manifest::{self, Manifest},
    provider::ProviderPolicy,
    registry::{Error, Preview},
};

const MAX_SNAPSHOT: u64 = 1024 * 1024;

pub(super) fn live_snapshot(directory: &Path, name: &str) -> Option<Vec<u8>> {
    let parent = fs::symlink_metadata(directory).ok()?;
    // SAFETY: geteuid has no preconditions. Both services run as the owner
    // of the shared storage overlay.
    let uid = unsafe { libc::geteuid() };
    if !parent.is_dir() || parent.uid() != uid || parent.mode() & 0o022 != 0 {
        return None;
    }
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(directory.join(name))
        .ok()?;
    let metadata = file.metadata().ok()?;
    if !metadata.is_file()
        || metadata.uid() != uid
        || metadata.mode() & 0o077 != 0
        || metadata.nlink() != 1
        || metadata.len() > MAX_SNAPSHOT
    {
        return None;
    }
    let mut bytes = Vec::new();
    (&file).take(MAX_SNAPSHOT + 1).read_to_end(&mut bytes).ok()?;
    // Atomic replacements invalidate the previous inode. A stopped Python
    // process leaves bytes on disk but no longer holds the exclusive lock.
    if bytes.len() as u64 != metadata.len()
        || file.metadata().ok()?.nlink() != 1
        || !matches!(file.try_lock_shared(), Err(TryLockError::WouldBlock))
    {
        return None;
    }
    Some(bytes)
}

#[derive(Deserialize)]
struct Host {
    environment: String,
    version: String,
    revision: String,
    host_identity: String,
    packages: BTreeMap<String, String>,
}

pub(super) fn python_policy(mut policy: ProviderPolicy) -> ProviderPolicy {
    policy.python_packages = None;
    if let Some(host) = live_snapshot(&policy.catalogue_directory, ".python-host.json")
        .and_then(|bytes| serde_json::from_slice::<Host>(&bytes).ok())
        && host.environment == std::env::var("APP_ENV").unwrap_or_else(|_| "prod".into())
        && host.version == policy.host_version
        && host.revision == policy.revision
        && manifest::digest(&host.host_identity)
    {
        policy.host_identity = host.host_identity;
        policy.python_packages = Some(Arc::new(host.packages));
    }
    policy
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Binding {
    image: String,
    url: String,
}

type Bindings = BTreeMap<String, Binding>;

fn runtime_bindings() -> &'static Bindings {
    static BINDINGS: OnceLock<Bindings> = OnceLock::new();
    BINDINGS.get_or_init(|| {
        std::env::var("PLUGIN_RUNTIME_BINDINGS").ok()
            .and_then(|value| serde_json::from_str(&value).ok())
            .unwrap_or_default()
    })
}

fn configured(binding: &Binding, image: &str) -> bool {
    if binding.image != image {
        return false;
    }
    let Some((_, rest)) = binding.url.split_once("://") else { return false };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    !authority.is_empty()
        && !authority.contains('@')
        && url::Url::parse(&binding.url).is_ok_and(|url| {
            matches!(url.scheme(), "http" | "https")
                && url.host_str().is_some()
                && url.username().is_empty()
                && url.password().is_none()
                && url.query().is_none()
                && url.fragment().is_none()
        })
}

fn installed(requirement: &str, policy: &ProviderPolicy) -> bool {
    let Some((name, version)) = requirement.split_once("==") else { return false };
    let Some(packages) = &policy.python_packages else { return false };
    // Match importlib.metadata's normalized distribution identity. Versions
    // are compared verbatim, including build tags and local version suffixes.
    let mut normalized = String::new();
    for ch in name.chars() {
        if matches!(ch, '-' | '_' | '.') {
            if !normalized.ends_with('-') {
                normalized.push('-');
            }
        } else {
            normalized.push(ch.to_ascii_lowercase());
        }
    }
    packages.get(&normalized).is_some_and(|actual| actual == version)
}

pub(super) fn compatibility(
    manifest: &Manifest,
    policy: &ProviderPolicy,
    presets_supported: bool,
) -> &'static str {
    if !manifest.python_format() {
        "unsupported_runtime"
    } else if !manifest.declarative() && !policy.allowed(&manifest.code) {
        "native_publisher_required"
    } else if !manifest.python_requirements().iter().all(|item| installed(item, policy)) {
        "missing_dependency"
    } else if !manifest.runtime_requirements().all(|(code, image)| {
        runtime_bindings().get(code).is_some_and(|binding| configured(binding, image))
    }) {
        "runtime_unconfigured"
    } else if !presets_supported {
        "unsupported_service"
    } else if !manifest.host_supported(&policy.host_version) {
        "host_version"
    } else {
        "supported"
    }
}

pub(super) async fn inspect(
    bundle: &VerifiedArchive,
    policy: &ProviderPolicy,
) -> Result<Preview, Error> {
    if !bundle.manifest.python_format() {
        return Err(Error::Archive(InvalidArchive::Invalid));
    }
    let status = if policy.watermark().await?.is_some_and(|index| index.is_revoked(&bundle.digest)) {
        "revoked"
    } else {
        compatibility(&bundle.manifest, policy, bundle.presets_supported)
    };
    Preview::new(
        &bundle.manifest,
        bundle.digest.clone(),
        bundle.signer.clone(),
        status,
        policy,
    )
}

#[cfg(test)]
mod tests;
