//! Combine verified local provider bundles with the signed remote index.

use std::{
    collections::BTreeMap,
    fs::{self, OpenOptions},
    io::{self, Read},
    os::unix::fs::OpenOptionsExt,
};

use chrono::Utc;

use super::{CatalogueRelease, SIGNATURE_BYTES, VerifiedIndex};
use crate::app::plugin::{
    archive::{self, MAX_UPLOAD_BYTES},
    provider::ProviderPolicy,
};

type Releases = BTreeMap<(String, String), CatalogueRelease>;

pub(in crate::app::plugin) async fn fetch(url: String, limit: Option<usize>) -> Option<Vec<u8>> {
    let client = reqwest::Client::builder()
        .https_only(true)
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .ok()?;
    let mut response = client
        .get(url)
        .header("Accept-Encoding", "identity")
        .send()
        .await
        .ok()?;
    if !response.status().is_success()
        || response
            .headers()
            .get_all("content-encoding")
            .iter()
            .any(|value| !value.as_bytes().eq_ignore_ascii_case(b"identity"))
    {
        return None;
    }
    let mut data = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if limit.is_some_and(|size| chunk.len() > size - data.len()) {
            return None;
        }
        if data.try_reserve(chunk.len()).is_err() {
            return None;
        }
        data.extend_from_slice(&chunk);
    }
    Some(data)
}

async fn snapshot(policy: &ProviderPolicy) -> io::Result<Option<VerifiedIndex>> {
    snapshot_with(policy, fetch).await
}

pub(in crate::app::plugin) async fn snapshot_with(
    policy: &ProviderPolicy,
    fetch: impl AsyncFn(String, Option<usize>) -> Option<Vec<u8>>,
) -> io::Result<Option<VerifiedIndex>> {
    let Some(cache) = policy.catalogue.clone() else {
        return Ok(None);
    };
    // A silent index server must not prevent the next revocation check.
    // Keep archive downloads independent and reuse the verified cache on outage.
    let index_request = async |url, limit| {
        crate::core::settings::remote_control(12, fetch(url, limit)).await.ok().flatten()
    };
    let envelope = async {
        let mut signature =
            index_request(format!("{}/index.sig", cache.origin), Some(SIGNATURE_BYTES)).await?;
        if signature.len() != SIGNATURE_BYTES {
            return None;
        }
        signature.extend(index_request(format!("{}/index.json", cache.origin), None).await?);
        Some(signature)
    }
    .await;
    tokio::task::spawn_blocking(move || {
        match envelope {
            Some(data) => cache.accept(&data, Utc::now),
            None => cache.load(),
        }
        .map_err(io::Error::other)?
        .map(Some)
        .ok_or_else(|| io::Error::other("Missing plugin watermark"))
    })
    .await?
}

fn local(
    policy: &ProviderPolicy,
    index: Option<&VerifiedIndex>,
    wanted: Option<&str>,
) -> io::Result<(Releases, Option<Vec<u8>>)> {
    let mut releases = Releases::new();
    let entries = match fs::read_dir(&policy.catalogue_directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok((releases, None)),
        Err(error) => return Err(error),
    };
    let mut count = 0;
    for entry in entries {
        let entry = entry?;
        if !entry.path().extension().is_some_and(|ext| ext == "zip")
            || !entry.file_type()?.is_file()
        {
            continue;
        }
        count += 1;
        if count > 64 {
            return Err(io::Error::other("Too many plugin archives"));
        }
        let file = match OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(entry.path())
        {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        if !file.metadata()?.is_file() {
            continue;
        }
        let mut bytes = Vec::new();
        file.take((MAX_UPLOAD_BYTES + 1) as u64)
            .read_to_end(&mut bytes)?;
        let Ok(bundle) = archive::read(&bytes, &policy.publishers) else {
            continue;
        };
        if index.is_some_and(|index| index.is_revoked(&bundle.digest)) {
            continue;
        }
        if let Some(digest) = wanted {
            if bundle.digest == digest {
                return Ok((releases, Some(bytes)));
            }
            continue;
        }
        let key = (
            bundle.manifest.code.clone(),
            bundle.manifest.version.clone(),
        );
        if releases
            .get(&key)
            .is_some_and(|old| old.digest != bundle.digest)
        {
            return Err(io::Error::other("Conflicting plugin identities"));
        }
        releases.insert(
            key,
            CatalogueRelease {
                manifest: bundle.manifest,
                signer: bundle.signer,
                unsupported_presets: !bundle.presets_supported,
                digest: bundle.digest,
            },
        );
    }
    Ok((releases, None))
}

pub(in crate::app::plugin) async fn list(
    policy: ProviderPolicy,
) -> io::Result<Vec<CatalogueRelease>> {
    let index = snapshot(&policy).await?;
    tokio::task::spawn_blocking(move || {
        let (mut releases, _) = local(&policy, index.as_ref(), None)?;
        if let Some(index) = index {
            for release in index.available(Utc::now()) {
                let key = (
                    release.manifest.code.clone(),
                    release.manifest.version.clone(),
                );
                releases.entry(key).or_insert_with(|| release.clone());
            }
        }
        Ok(releases.into_values().collect())
    })
    .await?
}

pub(in crate::app::plugin) async fn download(
    policy: ProviderPolicy,
    digest: String,
) -> io::Result<Option<Vec<u8>>> {
    let index = snapshot(&policy).await?;
    if index
        .as_ref()
        .is_some_and(|index| index.is_revoked(&digest))
    {
        return Ok(None);
    }
    let local_policy = policy.clone();
    let wanted = digest.clone();
    let (_, bytes) =
        tokio::task::spawn_blocking(move || local(&local_policy, None, Some(&wanted))).await??;
    if bytes.is_some() {
        return Ok(bytes);
    }
    let (Some(index), Some(cache)) = (index, &policy.catalogue) else {
        return Ok(None);
    };
    let Some(entry) = index
        .available(Utc::now())
        .find(|entry| entry.digest == digest)
    else {
        return Ok(None);
    };
    let bytes = fetch(
        format!("{}/archives/{digest}.zip", cache.origin),
        None,
    )
    .await
    .ok_or_else(|| io::Error::other("Plugin archive unavailable"))?;
    let publishers = policy.publishers.clone();
    let (bundle, bytes) =
        tokio::task::spawn_blocking(move || (archive::read(&bytes, &publishers), bytes)).await?;
    let bundle = bundle.map_err(|_| io::Error::other("Invalid catalogue archive"))?;
    if bundle.digest != digest || bundle.signer != entry.signer || bundle.manifest != entry.manifest
    {
        return Err(io::Error::other("Catalogue archive changed"));
    }
    // A revocation or expiry during transfer takes precedence over the download.
    let latest = snapshot(&policy).await?;
    Ok(latest
        .is_some_and(|index| index.available(Utc::now()).any(|item| item == entry))
        .then_some(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::plugin::provider_tests::{fixture_archive, fixture_policy};
    use sha2::{Digest, Sha256};

    #[tokio::test]
    async fn local_mirror_rechecks_archive_identity_and_rejects_conflicting_versions() {
        let policy = fixture_policy();
        let directory = &policy.catalogue_directory;
        let release = |host: &str| fixture_archive("synthetic.mirror", "1.0.0", host, "api_key");
        let bytes = release("https://first.example.invalid/v1");
        let digest = hex::encode(Sha256::digest(&bytes));
        fs::create_dir(directory).unwrap();
        fs::write(directory.join("invalid.zip"), b"broken").unwrap();
        fs::write(directory.join("first.zip"), &bytes).unwrap();
        fs::write(directory.join("copy.zip"), &bytes).unwrap();
        assert_eq!(list(policy.clone()).await.unwrap().len(), 1);
        assert_eq!(
            download(policy.clone(), digest.clone()).await.unwrap(),
            Some(bytes)
        );
        let other = release("https://second.example.invalid/v1");
        fs::write(directory.join("copy.zip"), &other).unwrap();
        assert!(list(policy.clone()).await.is_err());
        fs::remove_file(directory.join("first.zip")).unwrap();
        assert!(download(policy.clone(), digest).await.unwrap().is_none());
        fs::remove_dir_all(directory).unwrap();
    }
}
