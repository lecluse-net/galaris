//! Prepare a signed catalogue in a private directory and publish it atomically.

use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    fs::{self, File, OpenOptions},
    io::{BufRead, ErrorKind, Read, Write},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    time::SystemTime,
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use chrono::{DateTime, TimeDelta, Utc};
use galaris_runtime_protocol::{http_transport, receive, send};
use ring::signature::{Ed25519KeyPair, KeyPair};
use rustix::{
    fs::{CWD, RenameFlags, renameat_with},
    io::Errno,
};
use serde::Deserialize;
use serde_json::{Value, json};
use tempfile::Builder;
use zeroize::Zeroizing;

use crate::{
    VerificationError,
    bundles::{MAX_UPLOAD_BYTES, verify_bytes},
    manifest::{canonical_manifest, digest},
    public_key,
    remote_catalog::{
        Index, MAX_INDEX_BYTES, MAX_RELEASES, MAX_REVOCATIONS, Release, SIGNATURE_BYTES,
        parse_index,
    },
    sha256, verify,
};

const MAX_QUALIFICATION_BYTES: usize = 16 * 1024;
type Result<T> = std::result::Result<T, Failure>;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    candidates: PathBuf,
    output: PathBuf,
    catalogue_key: PathBuf,
    qualification_key: PathBuf,
    publishers: BTreeMap<String, String>,
    previous: Option<PathBuf>,
    revoke: Vec<String>,
}

enum Failure {
    Invalid(&'static str),
    Signature,
    Archive(VerificationError),
    Exists,
    Io(&'static str, std::io::Error),
}

impl Failure {
    fn frame(self) -> Value {
        let (code, message) = match self {
            Self::Invalid(reason) => ("invalid", reason.to_owned()),
            Self::Signature => ("invalid_signature", "Invalid Ed25519 signature".to_owned()),
            Self::Archive(error) => {
                return json!({"kind":"rejected","code":"archive","reason":error});
            }
            Self::Exists => (
                "exists",
                "The publication directory already exists".to_owned(),
            ),
            Self::Io(stage, error) => ("io", format!("{stage}: {error}")),
        };
        json!({"kind":"rejected","code":code,"reason":message})
    }
}

impl From<&'static str> for Failure {
    fn from(value: &'static str) -> Self {
        Self::Invalid(value)
    }
}

#[derive(Deserialize, Eq, Hash, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Check {
    Bundle,
    Compatibility,
    Permissions,
    Localization,
    Lifecycle,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Qualification {
    format_version: u32,
    digest: String,
    source_repository: String,
    source_commit: String,
    report_digest: String,
    checks: Vec<Check>,
}

impl Qualification {
    fn check(&self, expected: &str) -> Result<()> {
        if self.digest.trim() != expected {
            return Err("Qualification must name the approved archive digest".into());
        }
        let commit = self.source_commit.trim();
        let source = self.source_repository.trim();
        if self.format_version != 1
            || !digest(self.report_digest.trim())
            || !((commit.len() == 40 || commit.len() == 64)
                && commit
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f')))
            || source.len() > 2083
            || !http_transport::endpoint(source)
                .is_ok_and(|url| url.scheme() == "https" && url.query().is_none())
            || self.checks.len() != 5
            || self.checks.iter().collect::<HashSet<_>>().len() != 5
        {
            return Err("Invalid release qualification".into());
        }
        Ok(())
    }
}

fn read(path: &Path, limit: usize, stage: &'static str) -> Result<Vec<u8>> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
        .map_err(|error| Failure::Io(stage, error))?;
    if !file
        .metadata()
        .map_err(|error| Failure::Io(stage, error))?
        .is_file()
    {
        return Err("Publication input must be a regular file".into());
    }
    let mut bytes = Vec::new();
    file.take((limit + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|error| Failure::Io(stage, error))?;
    if bytes.is_empty() || bytes.len() > limit {
        return Err("Publication input is empty or exceeds its size limit".into());
    }
    Ok(bytes)
}

fn read_key(path: &Path) -> Result<Ed25519KeyPair> {
    let pem = Zeroizing::new(read(path, 4096, "read the catalogue signing key")?);
    let pem = std::str::from_utf8(&pem).map_err(|_| "Invalid catalogue private key")?;
    let body = pem
        .trim()
        .strip_prefix("-----BEGIN PRIVATE KEY-----")
        .and_then(|value| value.strip_suffix("-----END PRIVATE KEY-----"))
        .ok_or("An unencrypted Ed25519 PKCS#8 private key is required")?;
    let encoded = Zeroizing::new(
        body.bytes()
            .filter(|byte| !byte.is_ascii_whitespace())
            .collect::<Vec<_>>(),
    );
    let der = Zeroizing::new(
        STANDARD
            .decode(&*encoded)
            .map_err(|_| "Invalid catalogue private key")?,
    );
    Ed25519KeyPair::from_pkcs8_maybe_unchecked(&der)
        .map_err(|_| "Invalid catalogue private key".into())
}

fn write(path: &Path, data: &[u8], stage: &'static str) -> Result<()> {
    File::create(path)
        .and_then(|mut file| file.write_all(data).and_then(|()| file.sync_all()))
        .map_err(|error| Failure::Io(stage, error))
}

fn sync_dir(path: &Path, stage: &'static str) -> Result<()> {
    File::open(path)
        .and_then(|directory| directory.sync_all())
        .map_err(|error| Failure::Io(stage, error))
}

fn candidate_archives(directory: &Path) -> Result<Vec<PathBuf>> {
    let mut paths = Vec::new();
    for entry in fs::read_dir(directory)
        .map_err(|error| Failure::Io("read publication candidates", error))?
    {
        let path = entry
            .map_err(|error| Failure::Io("read publication candidate", error))?
            .path();
        if path.extension().is_some_and(|extension| extension == "zip") {
            if paths.len() == MAX_RELEASES {
                return Err("Too many archives in the publication staging area".into());
            }
            paths.push(path);
        }
    }
    paths.sort_unstable();
    Ok(paths)
}

struct Staging<'a> {
    root: &'a Path,
    reviewer: [u8; 32],
    qualifier: String,
    catalogue_signer: String,
    publishers: &'a BTreeMap<String, String>,
}

impl Staging<'_> {
    fn stage_release(
        &self,
        archive: &Path,
        proof: &Path,
        signature: &Path,
        expected: Option<&Release>,
        revoked: &BTreeSet<String>,
    ) -> Result<Release> {
        let content = read(archive, MAX_UPLOAD_BYTES, "read the publication archive")?;
        let bundle = verify_bytes(&content, self.publishers).map_err(Failure::Archive)?;
        if revoked.contains(&bundle.digest) {
            return Err("Qualification must name the approved, non-revoked archive digest".into());
        }
        if bundle.parsed.executable() {
            return Err("The public catalogue accepts declarative plugins only".into());
        }
        if bundle.signer == self.qualifier || bundle.signer == self.catalogue_signer {
            return Err(
                "Catalogue, qualification and publisher authorities must use different keys".into(),
            );
        }
        if let Some(expected) = expected
            && (bundle.digest != expected.digest
                || bundle.signer != expected.signer
                || canonical_manifest(&bundle.parsed)? != canonical_manifest(&expected.manifest)?)
        {
            return Err("Previous archive differs from the signed catalogue".into());
        }
        let proof = read(proof, MAX_QUALIFICATION_BYTES, "read the qualification")?;
        let signature = read(
            signature,
            SIGNATURE_BYTES,
            "read the qualification signature",
        )?;
        verify(&self.reviewer, &proof, &signature).map_err(|_| Failure::Signature)?;
        let qualification: Qualification =
            serde_json::from_slice(&proof).map_err(|_| "Invalid release qualification")?;
        qualification.check(&bundle.digest)?;
        let fingerprint = &bundle.digest;
        write(
            &self
                .root
                .join("archives")
                .join(format!("{fingerprint}.zip")),
            &content,
            "stage the qualified archive",
        )?;
        let directory = self.root.join("qualification");
        write(
            &directory.join(format!("{fingerprint}.json")),
            &proof,
            "stage the qualification",
        )?;
        write(
            &directory.join(format!("{fingerprint}.sig")),
            &signature,
            "stage the qualification signature",
        )?;
        Ok(Release {
            manifest: bundle.parsed,
            digest: bundle.digest,
            signer: bundle.signer,
        })
    }
}

fn stage(request: Request) -> Result<String> {
    match fs::symlink_metadata(&request.output) {
        Ok(_) => return Err(Failure::Exists),
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(Failure::Io("check the publication destination", error)),
    }
    let signing_key = read_key(&request.catalogue_key)?;
    let signing_public: [u8; 32] = signing_key
        .public_key()
        .as_ref()
        .try_into()
        .map_err(|_| "Invalid catalogue public key")?;
    let reviewer = read(
        &request.qualification_key,
        128,
        "read the qualification key",
    )?;
    let reviewer = std::str::from_utf8(&reviewer)
        .ok()
        .and_then(|value| public_key(value.trim()))
        .ok_or("Invalid qualification public key")?;
    if signing_public == reviewer {
        return Err("Catalogue and qualification authorities must use different keys".into());
    }
    if request.revoke.len() > MAX_REVOCATIONS || !request.revoke.iter().all(|value| digest(value)) {
        return Err("Invalid catalogue revocations".into());
    }
    let mut revoked: BTreeSet<_> = request.revoke.into_iter().collect();
    let paths = candidate_archives(&request.candidates)?;
    let now = DateTime::<Utc>::from(SystemTime::now()).fixed_offset();
    let (sequence, mut releases) = if let Some(previous) = &request.previous {
        let body = read(
            &previous.join("index.json"),
            MAX_INDEX_BYTES,
            "read the previous index",
        )?;
        let signature = read(
            &previous.join("index.sig"),
            SIGNATURE_BYTES,
            "read the previous index signature",
        )?;
        verify(&signing_public, &body, &signature).map_err(|_| Failure::Signature)?;
        let previous = parse_index(&body)?;
        if now < previous.issued_at {
            return Err("Publication time precedes the previous signed index".into());
        }
        revoked.extend(previous.revoked);
        (previous.sequence + 1, previous.releases)
    } else {
        (1, Vec::new())
    };
    if revoked.len() > MAX_REVOCATIONS {
        return Err("Too many catalogue revocations".into());
    }

    let parent = request
        .output
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let container = Builder::new()
        .prefix(".plugin-catalogue-")
        .tempdir_in(parent)
        .map_err(|error| Failure::Io("create private publication staging", error))?;
    let root = container.path().join("catalogue");
    fs::create_dir(&root)
        .and_then(|()| fs::create_dir(root.join("archives")))
        .and_then(|()| fs::create_dir(root.join("qualification")))
        .map_err(|error| Failure::Io("prepare the catalogue directory", error))?;
    let staging = Staging {
        root: &root,
        reviewer,
        qualifier: sha256(&reviewer),
        catalogue_signer: sha256(&signing_public),
        publishers: &request.publishers,
    };
    let mut staged = HashSet::new();
    for path in paths {
        let release = staging.stage_release(
            &path,
            &path.with_extension("qualification.json"),
            &path.with_extension("qualification.sig"),
            None,
            &revoked,
        )?;
        staged.insert(release.digest.clone());
        if let Some(existing) = releases
            .iter_mut()
            .find(|existing| existing.digest == release.digest)
        {
            *existing = release;
        } else {
            releases.push(release);
        }
    }
    // Validate the new index before copying the retained releases.
    let index = Index {
        format_version: 1,
        sequence,
        issued_at: now,
        expires_at: now + TimeDelta::days(1),
        releases,
        revoked: revoked.iter().cloned().collect(),
    };
    let body =
        serde_json::to_string(&index).map_err(|_| "Could not encode the publication index")?;
    if body.len() > MAX_INDEX_BYTES {
        return Err("Signed catalogue exceeds the reader's size limit".into());
    }
    parse_index(body.as_bytes())?;
    for release in &index.releases {
        let fingerprint = &release.digest;
        if revoked.contains(fingerprint) || staged.contains(fingerprint) {
            continue;
        }
        let previous = request
            .previous
            .as_ref()
            .ok_or("Missing source for a retained release")?;
        let proof = previous.join("qualification");
        staging.stage_release(
            &previous.join("archives").join(format!("{fingerprint}.zip")),
            &proof.join(format!("{fingerprint}.json")),
            &proof.join(format!("{fingerprint}.sig")),
            Some(release),
            &revoked,
        )?;
    }
    write(
        &root.join("index.json"),
        body.as_bytes(),
        "stage the catalogue index",
    )?;
    write(
        &root.join("index.sig"),
        signing_key.sign(body.as_bytes()).as_ref(),
        "stage the catalogue signature",
    )?;
    sync_dir(&root.join("archives"), "synchronize the archives directory")?;
    sync_dir(
        &root.join("qualification"),
        "synchronize the qualification directory",
    )?;
    sync_dir(&root, "synchronize the prepared catalogue")?;
    renameat_with(CWD, &root, CWD, &request.output, RenameFlags::NOREPLACE).map_err(|error| {
        if error == Errno::EXIST {
            Failure::Exists
        } else {
            Failure::Io("publish the catalogue", error.into())
        }
    })?;
    sync_dir(parent, "synchronize the published catalogue destination")?;
    Ok(body)
}

pub fn run(
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> std::result::Result<(), &'static str> {
    let request = serde_json::from_value(receive(input)?)
        .map_err(|_| "invalid catalogue publication request")?;
    let result = stage(request);
    match result {
        Ok(index_json) => send(output, json!({"kind":"staged","index_json":index_json})),
        Err(error) => send(output, error.frame()),
    }
}
