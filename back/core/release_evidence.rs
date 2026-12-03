//! Read-only promotion gate over a local, already loaded release bundle.
//!
//! The caller remains responsible for checking the archive's file manifest,
//! exact tested-image marker, Docker image identities and installed backend.
//! This gate binds those image names to the upgrade and restoration evidence.

use std::{
    collections::BTreeMap,
    ffi::OsString,
    fmt,
    fs::File,
    io::{self, Read},
    path::{Path, PathBuf},
};

use serde::Deserialize;
use sha2::{Digest, Sha256};

const SOURCE: &str = "SOURCE_COMMIT";
const IMAGES: &str = "IMAGE_IDS";
const UPGRADE: &str = "UPGRADE_QUALIFICATION.json";
const QUALIFICATION: &str = "QUALIFICATION.json";
// Only evidence metadata, never image archives, enters memory.
const EVIDENCE_LIMIT: u64 = 16 * 1024 * 1024;
const BACKEND_TAG: &str = "galaris-release-back:";

#[derive(Debug)]
pub enum Error {
    Read(&'static str, io::ErrorKind),
    Invalid(&'static str),
    Oversized(&'static str),
    UncommittedSource,
    CandidateMismatch,
    PreviousImageMissing,
    UpgradeNotPassed,
    MissingTestProvenance,
    QualifiedImagesMismatch,
    UpgradeDigestMismatch,
    InstalledImageMismatch,
}

impl fmt::Display for Error {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        let detail = match self {
            Self::Read(name, kind) => {
                return write!(out, "Could not read release evidence {name}: {kind}");
            }
            Self::Invalid(name) => return write!(out, "Invalid release evidence {name}"),
            Self::Oversized(name) => {
                return write!(out, "Release evidence {name} exceeds its size limit");
            }
            Self::UncommittedSource => "A working-tree qualification is not a committed release",
            Self::CandidateMismatch => "Upgrade evidence does not match the candidate backend",
            Self::PreviousImageMissing => "Upgrade evidence requires the previous immutable image",
            Self::UpgradeNotPassed => "Upgrade and coordinated restoration must both have passed",
            Self::MissingTestProvenance => "Upgrade test provenance is missing",
            Self::QualifiedImagesMismatch => "Qualification belongs to different images",
            Self::UpgradeDigestMismatch => "Upgrade evidence changed after qualification",
            Self::InstalledImageMismatch => {
                "Installed backend differs from the qualified previous image; rehearse this upgrade first"
            }
        };
        out.write_str(detail)
    }
}

impl std::error::Error for Error {}

#[derive(Deserialize)]
struct Upgrade {
    candidate_image: Option<String>,
    previous_image: Option<String>,
    convergence: Option<String>,
    restoration: Option<String>,
    tests_commit: Option<String>,
    tests_sha256: Option<String>,
}

#[derive(Deserialize)]
struct Qualification {
    images: Option<BTreeMap<String, String>>,
    upgrade_sha256: Option<String>,
}

/// Check the four evidence files consulted by the legacy promotion command.
/// An empty installed image means a first install. A currently installed
/// candidate is valid so that a completed upgrade can be repeated.
pub fn validate_promotion(directory: &Path, installed: &str) -> Result<(), Error> {
    let source = read(directory, SOURCE)?;
    let source = utf8(&source, SOURCE)?.trim_matches(python_whitespace);
    if source.len() != 40
        || !source
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    {
        return Err(Error::UncommittedSource);
    }

    let raw_images = read(directory, IMAGES)?;
    let images = image_ids(utf8(&raw_images, IMAGES)?)?;
    // Hash the very bytes that were parsed, not a second read of a path
    // that may have changed between parsing and hashing.
    let raw_upgrade = read(directory, UPGRADE)?;
    let upgrade: Upgrade =
        serde_json::from_slice(&raw_upgrade).map_err(|_| Error::Invalid(UPGRADE))?;
    let (previous, candidate) = verify_upgrade(&upgrade, &images)?;

    let qualification: Qualification = serde_json::from_slice(&read(directory, QUALIFICATION)?)
        .map_err(|_| Error::Invalid(QUALIFICATION))?;
    if qualification.images.as_ref() != Some(&images) {
        return Err(Error::QualifiedImagesMismatch);
    }
    let digest = format!("{:x}", Sha256::digest(&raw_upgrade));
    if qualification.upgrade_sha256.as_deref() != Some(digest.as_str()) {
        return Err(Error::UpgradeDigestMismatch);
    }
    if !installed.is_empty() && installed != previous && installed != candidate {
        return Err(Error::InstalledImageMismatch);
    }
    Ok(())
}

fn verify_upgrade<'a>(
    upgrade: &'a Upgrade,
    images: &BTreeMap<String, String>,
) -> Result<(&'a str, &'a str), Error> {
    let mut backends = images
        .iter()
        .filter(|(tag, _)| tag.starts_with(BACKEND_TAG));
    let candidate = upgrade
        .candidate_image
        .as_deref()
        .ok_or(Error::CandidateMismatch)?;
    if backends.next().map(|(_, id)| id.as_str()) != Some(candidate) || backends.next().is_some() {
        return Err(Error::CandidateMismatch);
    }
    // This is the legacy evidence check. Docker identities themselves are
    // inspected by load-release.sh. Do not invent another digest syntax here.
    let previous = upgrade
        .previous_image
        .as_deref()
        .filter(|value| value.starts_with("sha256:"))
        .ok_or(Error::PreviousImageMissing)?;
    if upgrade.convergence.as_deref() != Some("passed")
        || upgrade.restoration.as_deref() != Some("passed")
    {
        return Err(Error::UpgradeNotPassed);
    }
    if upgrade.tests_commit.as_deref().is_none_or(str::is_empty)
        || upgrade.tests_sha256.as_deref().is_none_or(str::is_empty)
    {
        return Err(Error::MissingTestProvenance);
    }
    Ok((previous, candidate))
}

fn read(directory: &Path, name: &'static str) -> Result<Vec<u8>, Error> {
    let path = directory.join(name);
    // A non-file evidence entry (e.g. a FIFO) is never an emitted bundle file.
    if !path
        .metadata()
        .map_err(|error| Error::Read(name, error.kind()))?
        .is_file()
    {
        return Err(Error::Invalid(name));
    }
    let file = File::open(path).map_err(|error| Error::Read(name, error.kind()))?;
    let mut bytes = Vec::new();
    file.take(EVIDENCE_LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| Error::Read(name, error.kind()))?;
    if bytes.len() as u64 > EVIDENCE_LIMIT {
        return Err(Error::Oversized(name));
    }
    Ok(bytes)
}

fn utf8<'a>(data: &'a [u8], name: &'static str) -> Result<&'a str, Error> {
    std::str::from_utf8(data).map_err(|_| Error::Invalid(name))
}

fn python_whitespace(ch: char) -> bool {
    ch.is_whitespace() || matches!(ch, '\u{001c}'..='\u{001f}')
}

fn image_ids(text: &str) -> Result<BTreeMap<String, String>, Error> {
    let mut images = BTreeMap::new();
    for line in text.lines() {
        let mut words = line
            .split(python_whitespace)
            .filter(|word| !word.is_empty());
        match (words.next(), words.next(), words.next()) {
            // Same map as the legacy dictionary. The outer loader owns tag
            // and archive verification, not this internal evidence parser.
            (Some(digest), Some(tag), None) => {
                images.insert(tag.to_owned(), digest.to_owned());
            }
            _ => return Err(Error::Invalid(IMAGES)),
        }
    }
    Ok(images)
}

/// CLI adapter for the existing immutable-image promotion invocation.
pub fn run(args: Vec<OsString>) -> i32 {
    let Some((directory, installed)) = arguments(args) else {
        eprintln!(
            "Usage: galaris-runtime release-evidence promote DIRECTORY [--installed IMAGE_ID]"
        );
        return 2;
    };
    match validate_promotion(&directory, &installed) {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("{error}");
            1
        }
    }
}

fn arguments(args: Vec<OsString>) -> Option<(PathBuf, String)> {
    let mut args = args.into_iter();
    if args.next()? != "promote" {
        return None;
    }
    let directory = PathBuf::from(args.next()?);
    let installed = match args.next() {
        None => String::new(),
        Some(flag) if flag == "--installed" => args.next()?.into_string().ok()?,
        Some(_) => return None,
    };
    (args.next().is_none()).then_some((directory, installed))
}

#[cfg(test)]
#[path = "release_evidence_tests.rs"]
mod tests;
