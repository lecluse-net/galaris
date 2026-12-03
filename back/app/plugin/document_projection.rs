//! Effective signed WASM Document contributions from the durable plugin selection.
//!
//! The Documents domain owns format registration and access to document bytes.
//! This boundary grants only code and metadata from a still-selected archive.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    sync::Arc,
};

use galaris_database::{Error, PgConnection, Row, query, query_scalar};
use ring::rand::{SecureRandom, SystemRandom};
use serde::de::DeserializeOwned;

use crate::{
    admin::CatalogueRevocations,
    bundles::VerifiedArchive,
    manifest::{Manifest, WasmContribution},
    registry_read::{StoredArchive, verified_archive},
    sha256,
    wasm_document::extract_source,
};

#[derive(Clone)]
pub struct HostPolicy {
    pub(super) publishers: Arc<BTreeMap<String, String>>,
    pub(super) executable: Arc<BTreeSet<String>>,
    pub(super) host_version: Arc<str>,
    pub(super) host_revision: Arc<str>,
    pub(super) host_identity: Arc<str>,
    pub(super) forced_host: Option<Arc<str>>,
}

impl HostPolicy {
    pub fn version(&self) -> &str {
        &self.host_version
    }

    pub fn from_distribution() -> Result<Self, String> {
        fn config<T: DeserializeOwned + Default>(name: &str) -> Result<T, String> {
            match std::env::var(name) {
                Ok(value) => serde_json::from_str(&value).map_err(|_| format!("Invalid {name}")),
                Err(std::env::VarError::NotPresent) => Ok(T::default()),
                Err(_) => Err(format!("Invalid {name}")),
            }
        }
        let host_version =
            fs::read_to_string("/opt/galaris-version").unwrap_or_else(|_| "development".to_owned());
        let revision =
            fs::read_to_string("/opt/galaris-revision").unwrap_or_else(|_| "unknown".to_owned());
        let environment = std::env::var("APP_ENV").unwrap_or_else(|_| "prod".to_owned());
        Self::new(
            config("PLUGIN_TRUSTED_PUBLISHERS")?,
            config("PLUGIN_EXECUTABLE_PUBLISHERS")?,
            host_version.trim(),
            &environment,
            revision.trim(),
        )
    }

    pub fn new(
        publishers: BTreeMap<String, String>,
        executable: BTreeSet<String>,
        host_version: &str,
        environment: &str,
        revision: &str,
    ) -> Result<Self, String> {
        // A force from an unversioned process is bound to that process. Only
        // confirmation for an exact, known dev build can survive restart.
        let revision_known = (40..=64).contains(&revision.len())
            && revision
                .bytes()
                .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'));
        let identity_revision = if revision_known {
            revision.to_owned()
        } else {
            let mut session = [0; 16];
            SystemRandom::new()
                .fill(&mut session)
                .map_err(|_| "Could not create plugin host session identity")?;
            hex::encode(session)
        };
        let host_identity: Arc<str> = Arc::from(sha256(
            format!("{environment}:{host_version}:{identity_revision}").as_bytes(),
        ));
        let forced_host = (environment == "dev").then(|| host_identity.clone());
        Ok(Self {
            publishers: Arc::new(publishers),
            executable: Arc::new(executable),
            host_version: Arc::from(host_version),
            host_revision: Arc::from(revision),
            host_identity,
            forced_host,
        })
    }

    fn allows(&self, manifest: &Manifest, forced_host: Option<&str>) -> bool {
        manifest.contains_only_wasm_documents() && self.allows_executable(manifest, forced_host)
    }

    fn allows_executable(&self, manifest: &Manifest, forced_host: Option<&str>) -> bool {
        let (code, _) = manifest.identity();
        let Some((publisher, _)) = code.split_once('.') else {
            return false;
        };
        self.executable.contains(publisher)
            && (manifest.host_supported(&self.host_version)
                || forced_host.is_some() && forced_host == self.forced_host.as_deref())
    }
}

pub struct WasmDocument {
    pub code: String,
    pub provider: String,
    pub format_version: u32,
    pub digest: String,
    pub label_en: String,
    pub label_fr: String,
    pub media_type: String,
    pub import_extension: String,
    pub editor_module: Vec<u8>,
    pub starter: Vec<u8>,
    module: Vec<u8>,
    max_input: usize,
    max_text: usize,
}

impl WasmDocument {
    /// Execute only the signed codec admitted for this format, under the same ABI limits.
    pub fn extract(&self, content: &[u8]) -> Result<String, &'static str> {
        extract_source(&self.module, content, self.max_input, self.max_text)
    }
}

#[derive(Clone, Copy)]
pub enum Selection<'a> {
    All,
    Digest(&'a str),
}

struct Selected {
    stored: StoredArchive,
    digest: String,
    forced_host: Option<String>,
}

fn admitted_documents(row: Selected, policy: &HostPolicy) -> Option<Vec<WasmDocument>> {
    let bundle = verified_archive(&row.stored, &row.digest, &policy.publishers).ok()?;
    if !policy.allows(&bundle.parsed, row.forced_host.as_deref()) {
        return None;
    }
    wasm_documents(&bundle, &row)
}

fn wasm_documents(bundle: &VerifiedArchive, row: &Selected) -> Option<Vec<WasmDocument>> {
    bundle
        .parsed
        .wasm_contributions()
        .map(|contribution| {
            let WasmContribution::Document {
                code,
                label_en,
                label_fr,
                version,
                media_type,
                source_extension,
                max_input_bytes,
                max_text_bytes,
            } = contribution
            else {
                return None;
            };
            Some(WasmDocument {
                code: code.to_owned(),
                provider: row.stored.code.clone(),
                format_version: version,
                digest: row.digest.clone(),
                label_en: label_en.to_owned(),
                label_fr: label_fr.to_owned(),
                media_type: media_type.to_owned(),
                import_extension: source_extension.to_owned(),
                editor_module: bundle.member(&format!("frontend/{code}.mjs"))?.to_vec(),
                starter: bundle.member(&format!("backend/{code}.bin"))?.to_vec(),
                module: bundle.member(&format!("backend/{code}.wasm"))?.to_vec(),
                max_input: max_input_bytes,
                max_text: max_text_bytes,
            })
        })
        .collect()
}

pub async fn read(
    connection: &mut PgConnection,
    policy: &HostPolicy,
    selection: Selection<'_>,
) -> Result<Vec<Vec<WasmDocument>>, Error> {
    let rows = selected(connection, policy, selection, false).await?;
    let policy = policy.clone();
    tokio::task::spawn_blocking(move || {
        rows.into_iter().filter_map(|row| admitted_documents(row, &policy)).collect()
    })
    .await
    .map_err(|_| Error::Protocol("Plugin document preparation did not complete".to_owned()))
}

/// Upper bound before a caller decodes a binary editor's transport envelope.
pub const MAX_DOCUMENT_INPUT_BYTES: usize = crate::wasm_guest::MAX_TRANSFER_BYTES;

/// Read Document mutation candidates under the executable trust policy. A digest
/// selection is the final admission and holds its release row through the
/// caller's write, so withdrawal or SQL revocation cannot overtake the commit.
/// The signed catalogue watermark may also be ahead of SQL reconciliation.
pub async fn read_for_mutation(
    connection: &mut PgConnection,
    policy: &HostPolicy,
    revocations: &CatalogueRevocations,
    selection: Selection<'_>,
) -> Result<Vec<Vec<WasmDocument>>, Error> {
    let rows = selected(
        connection, policy, selection, matches!(selection, Selection::Digest(_)),
    ).await?;
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let revoked = revocations.cached().await
        .map_err(|_| Error::Protocol("Plugin catalogue revocation watermark unavailable".into()))?;
    let policy = policy.clone();
    tokio::task::spawn_blocking(move || {
        rows.into_iter()
            .filter(|row| !revoked.contains(&row.digest))
            .filter_map(|row| admitted_documents(row, &policy))
            .collect()
    })
    .await
    .map_err(|_| Error::Protocol("Plugin document preparation did not complete".into()))
}

/// A v3 contribution's declarative codec, never an executable source file.
pub struct DeclarativeDocument {
    pub code: String,
    pub provider: String,
    pub version: u32,
    pub digest: String,
    pub definition: Vec<u8>,
}

pub struct SummaryRelease {
    pub wasm: Vec<WasmDocument>,
    pub declarative: Vec<DeclarativeDocument>,
}

/// A caller-owned transaction retains the active release's share lock until
/// its summary eligibility writes finish. HTML editors need not be mounted.
pub async fn read_summary_releases(connection: &mut PgConnection) -> Result<Vec<SummaryRelease>, Error> {
    let active: bool = query_scalar("SELECT EXISTS(SELECT 1 FROM public.plugin_releases WHERE active AND installed AND NOT revoked)")
        .fetch_one(&mut *connection).await?;
    if !active {
        return Ok(Vec::new());
    }
    let policy = HostPolicy::from_distribution().map_err(Error::Protocol)?;
    let rows = selected(connection, &policy, Selection::All, true).await?;
    tokio::task::spawn_blocking(move || rows.into_iter().filter_map(|row| {
        let bundle = verified_archive(&row.stored, &row.digest, &policy.publishers).ok()?;
        if !bundle.parsed.contains_only_v3_documents()
            || !policy.allows_executable(&bundle.parsed, row.forced_host.as_deref())
        {
            return None;
        }
        let wasm = wasm_documents(&bundle, &row)?;
        let declarative = bundle.parsed.declarative_document_versions().map(|(code, version)| {
            Some(DeclarativeDocument { code: code.to_owned(), provider: row.stored.code.clone(), version,
                digest: row.digest.clone(), definition: bundle.member(&format!("backend/{code}.json"))?.to_vec() })
        }).collect::<Option<Vec<_>>>()?;
        Some(SummaryRelease { wasm, declarative })
    }).collect()).await
        .map_err(|_| Error::Protocol("Plugin summary format preparation did not complete".to_owned()))
}

async fn selected(connection: &mut PgConnection, policy: &HostPolicy, selection: Selection<'_>, lock: bool) -> Result<Vec<Selected>, Error> {
    if policy.executable.is_empty() || policy.publishers.is_empty() {
        return Ok(Vec::new());
    }
    let digest = match selection {
        Selection::All => None,
        Selection::Digest(digest) => Some(digest),
    };
    // The existing activation receipt records the successful browser module
    // qualification and generation commit. A failed replacement does not alter it.
    let locking = if lock { " FOR SHARE OF release" } else { "" };
    query(&format!(
        "SELECT archive, code, version, signer, manifest, digest, forced_host
         FROM public.plugin_releases AS release
         WHERE active AND installed AND NOT revoked
           AND ($1::TEXT IS NULL OR digest = $1)
           AND octet_length(archive) <= $2
           AND split_part(code, '.', 1) = ANY($3)
           AND 'activated' = (
               SELECT event.operation FROM public.plugin_events AS event
               WHERE event.release_id = release.id AND event.operation <> 'activation_error'
               ORDER BY event.id DESC LIMIT 1
           )
         ORDER BY code{locking}",
    ))
    .bind(digest)
    .bind(super::bundles::MAX_UPLOAD_BYTES as i32)
    .bind(policy.executable.iter().cloned().collect::<Vec<_>>())
    .try_map(|row| {
        Ok(Selected {
            stored: StoredArchive {
                bytes: row.try_get("archive")?,
                code: row.try_get("code")?,
                version: row.try_get("version")?,
                signer: row.try_get("signer")?,
                manifest: row.try_get("manifest")?,
            },
            digest: row.try_get("digest")?,
            forced_host: row.try_get("forced_host")?,
        })
    })
    .fetch_all(connection)
    .await
}
