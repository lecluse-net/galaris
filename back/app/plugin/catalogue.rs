//! Verification and freshness rules for the operator's signed HTTPS catalogue.

use std::collections::BTreeSet;

use chrono::{DateTime, Datelike, TimeDelta, Timelike, Utc};
use ed25519_dalek::{Signature, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::manifest::{Manifest, digest, strip};

pub(super) mod cache;
pub(super) mod mirror;

const SIGNATURE_BYTES: usize = 64;
const MAX_INDEX_BYTES: usize = 1024 * 1024;
const MAX_SEQUENCE: u64 = (1 << 53) - 1;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CatalogueRelease {
    pub(super) manifest: Manifest,
    pub(super) digest: String,
    pub(super) signer: String,
    #[serde(skip)]
    pub(super) unsupported_presets: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct CatalogueIndex {
    format_version: u32,
    sequence: u64,
    issued_at: DateTime<Utc>,
    expires_at: DateTime<Utc>,
    releases: Vec<CatalogueRelease>,
    revoked: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum InvalidIndex {
    Size,
    Signature,
    Contents,
    PublisherAuthority,
}

#[derive(Debug)]
pub(super) struct VerifiedIndex(CatalogueIndex);

impl VerifiedIndex {
    pub(super) fn read(envelope: &[u8], key: &[u8; 32]) -> Result<Self, InvalidIndex> {
        if !(SIGNATURE_BYTES + 1..=SIGNATURE_BYTES + MAX_INDEX_BYTES).contains(&envelope.len()) {
            return Err(InvalidIndex::Size);
        }
        let (signature, body) = envelope.split_at(SIGNATURE_BYTES);
        let key = VerifyingKey::from_bytes(key).map_err(|_| InvalidIndex::Signature)?;
        let signature = Signature::from_slice(signature).map_err(|_| InvalidIndex::Signature)?;
        key.verify_strict(body, &signature).map_err(|_| InvalidIndex::Signature)?;
        let mut index: CatalogueIndex =
            serde_json::from_slice(body).map_err(|_| InvalidIndex::Contents)?;
        if index.format_version != 1
            || !(1..=MAX_SEQUENCE).contains(&index.sequence)
            || [index.issued_at, index.expires_at].iter().any(|instant| {
                !(1..=9999).contains(&instant.year()) || instant.nanosecond() >= 1_000_000_000
            })
            || index.issued_at >= index.expires_at
            || index.expires_at - index.issued_at > TimeDelta::days(7)
            || index.releases.len() > 128
            || index.revoked.len() > 2_048
        {
            return Err(InvalidIndex::Contents);
        }
        let mut identities = BTreeSet::new();
        let mut digests = BTreeSet::new();
        let authority = hex::encode(Sha256::digest(key.as_bytes()));
        for release in &mut index.releases {
            strip(&mut release.digest);
            strip(&mut release.signer);
            if !release.manifest.normalize()
                || !digest(&release.digest)
                || !digest(&release.signer)
                || !identities.insert((&release.manifest.code, &release.manifest.version))
                || !digests.insert(&release.digest)
            {
                return Err(InvalidIndex::Contents);
            }
            if release.signer == authority {
                return Err(InvalidIndex::PublisherAuthority);
            }
        }
        let mut revoked = BTreeSet::new();
        for value in &mut index.revoked {
            strip(value);
            if !digest(value) || !revoked.insert(value) {
                return Err(InvalidIndex::Contents);
            }
        }
        Ok(Self(index))
    }

    fn current(&self, now: DateTime<Utc>) -> bool {
        self.0.issued_at <= now && now < self.0.expires_at
    }

    /// Accept a freshly verified index only when it advances the watermark
    /// without removing any revocation. An expired watermark still applies.
    pub(super) fn supersedes(&self, previous: Option<&Self>, now: DateTime<Utc>) -> bool {
        self.current(now)
            && previous.is_none_or(|previous| {
                self.0.sequence > previous.0.sequence
                    && previous.0.revoked.iter().all(|value| self.is_revoked(value))
            })
    }

    pub(super) fn revocations(&self) -> &[String] { &self.0.revoked }

    pub(super) fn is_revoked(&self, digest: &str) -> bool {
        self.0.revoked.iter().any(|value| value == digest)
    }

    pub(super) fn available(
        &self,
        now: DateTime<Utc>,
    ) -> impl Iterator<Item = &CatalogueRelease> {
        self.0.releases.iter().filter(move |release| {
            self.current(now) && !self.is_revoked(&release.digest)
        })
    }
}

#[cfg(test)]
mod tests;
