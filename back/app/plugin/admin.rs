//! Native admission of a signed release into the existing plugin registry.
//! Installation does not grant activation, publish presets or run a module.

use std::{
    collections::HashSet,
    fs,
    io::{self, Write},
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use chrono::{DateTime, Utc};
use galaris_database::{Error, PgConnection, Postgres, Transaction};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    VerificationError,
    bundles::{MAX_UPLOAD_BYTES, VerifiedArchive, verify_bytes},
    document_projection::HostPolicy,
    manifest::{Manifest, canonical_manifest, digest, namespaced_code},
    public_key,
    registry::{
        self, Action, Actor, Confirmation as RegistryConfirmation, Failure, Install, Release,
    },
    registry_read::{event_rows, inventory_rows, release_rows},
    remote_catalog::cached_revocations,
    service_projection, sha256,
};

pub const ARCHIVE_LIMIT: usize = MAX_UPLOAD_BYTES;

#[derive(Debug)]
pub enum Rejection {
    Invalid(&'static str),
    TooLarge,
    Forbidden(&'static str),
    Conflict(&'static str),
    Activation(&'static str, &'static str),
    Unavailable(&'static str),
    Storage(&'static str, Error),
    Internal(&'static str),
}

impl From<VerificationError> for Rejection {
    fn from(error: VerificationError) -> Self {
        match error {
            VerificationError::InvalidBundle => Self::Invalid("invalid_bundle"),
            VerificationError::InvalidSignature => Self::Invalid("invalid_signature"),
            VerificationError::UntrustedPublisher => Self::Invalid("untrusted_publisher"),
            VerificationError::ArchiveTooLarge => Self::TooLarge,
        }
    }
}

pub(super) fn storage(stage: &'static str, error: Failure) -> Rejection {
    match error {
        Failure::Rejected(code) => Rejection::Conflict(code),
        Failure::Invalid(reason) => Rejection::Internal(reason),
        Failure::Sql(error) => Rejection::Storage(stage, error),
    }
}

#[derive(Serialize)]
pub struct Preview {
    pub(super) manifest: Value,
    pub(super) digest: String,
    pub(super) signer: String,
    pub(super) compatibility: &'static str,
    pub(super) host_version: String,
    pub(super) host_identity: String,
    pub(super) can_force: bool,
}

pub struct Candidate {
    verified: VerifiedArchive,
    preview: Preview,
    archive: Vec<u8>,
}

impl Candidate {
    pub fn preview(&self) -> &Preview {
        &self.preview
    }
}

pub async fn prepare(policy: &HostPolicy, archive: Vec<u8>) -> Result<Candidate, Rejection> {
    let policy = policy.clone();
    tokio::task::spawn_blocking(move || {
        let verified = verify_bytes(&archive, &policy.publishers)?;
        let code = verified.parsed.identity().0;
        let publisher = code
            .split_once('.')
            .map(|(publisher, _)| publisher)
            .unwrap_or_default();
        let executable = verified.parsed.contains_only_wasm_documents()
            || verified.parsed.is_wasm_preview_family()
            || verified.parsed.contains_http_file_protocols()
            || verified.parsed.contains_only_native_providers();
        let services = service_projection::supports(&verified, &policy);
        let compatibility = if verified.parsed.legacy_executable() {
            "legacy_executable"
        } else if (!executable && !verified.parsed.contains_only_data_templates()
            || verified.parsed.is_mixed_wasm_preview_family()) && !services
        {
            // A supported preview does not qualify an unrelated or invalid preset.
            return Err(Rejection::Invalid("invalid_bundle"));
        } else if executable && !policy.executable.contains(publisher) {
            "native_publisher_required"
        } else if !verified.parsed.host_supported(&policy.host_version) {
            "host_version"
        } else {
            "supported"
        };
        let manifest = canonical_manifest(&verified.parsed).map_err(Rejection::Internal)?;
        let preview = Preview {
            manifest,
            digest: verified.digest.clone(),
            signer: verified.signer.clone(),
            compatibility,
            host_version: policy.host_version.to_string(),
            host_identity: policy.host_identity.to_string(),
            can_force: compatibility == "host_version" && policy.forced_host.is_some(),
        };
        Ok(Candidate {
            verified,
            preview,
            archive,
        })
    })
    .await
    .map_err(|_| Rejection::Internal("prepare signed installation"))?
}

#[derive(Clone)]
pub struct Confirmation {
    pub digest: String,
    pub host_identity: String,
    pub force: bool,
}

#[derive(Serialize)]
pub struct Installed {
    #[serde(flatten)]
    pub(super) preview: Preview,
    pub(super) installed: bool,
    pub(super) selected: bool,
    pub(super) active: bool,
    pub(super) forced: bool,
}

impl Installed {
    pub fn selected_digest(&self) -> Option<&str> {
        self.selected.then_some(&self.preview.digest)
    }

    pub fn set_effective(&mut self, effective: bool) {
        self.active = self.selected && effective;
    }

    pub fn can_project_active(&self) -> bool {
        self.installed
            && self.selected
            && (self.preview.compatibility == "supported" || self.preview.can_force && self.forced)
    }
}

pub fn valid_plugin_code(code: &str) -> bool {
    namespaced_code(code)
}

fn release_view(
    updated: Release,
    manifest: &Manifest,
    policy: &HostPolicy,
) -> Result<Installed, Rejection> {
    let services = supports_stored_presets(&updated, manifest, policy);
    let preview = catalogue_preview(
        policy,
        manifest,
        updated.digest,
        updated.signer,
        updated.revoked,
        services,
    )?;
    let forced = updated.forced_host.is_some()
        && updated.forced_host.as_deref() == policy.forced_host.as_deref();
    Ok(Installed {
        preview,
        installed: updated.installed,
        selected: updated.active,
        active: false,
        forced,
    })
}

fn supports_stored_presets(release: &Release, manifest: &Manifest, policy: &HostPolicy) -> bool {
    (manifest.contains_only_service_presets() || manifest.is_mixed_wasm_preview_family())
        && serde_json::from_str::<Vec<Value>>(&release.presets).is_ok_and(|values| {
            service_projection::presets(manifest, &values, policy.version()).is_ok()
        })
}

pub(super) fn catalogue_preview(
    policy: &HostPolicy,
    manifest: &Manifest,
    digest: String,
    signer: String,
    revoked: bool,
    service_presets: bool,
) -> Result<Preview, Rejection> {
    let publisher = manifest
        .identity()
        .0
        .split_once('.')
        .map(|(publisher, _)| publisher)
        .unwrap_or_default();
    let compatibility = if revoked {
        "revoked"
    } else if !policy
        .publishers
        .get(publisher)
        .and_then(|value| public_key(value))
        .is_some_and(|key| sha256(&key) == signer)
    {
        "untrusted_publisher"
    } else if manifest.legacy_executable() {
        "legacy_executable"
    } else if !((manifest.is_wasm_preview_family() && !manifest.is_mixed_wasm_preview_family())
        || manifest.contains_only_wasm_documents()
        || manifest.contains_http_file_protocols()
        || manifest.contains_only_native_providers()
        || manifest.contains_only_data_templates()
        || service_presets)
    {
        "unsupported_runtime"
    } else if manifest.executable() && !policy.executable.contains(publisher) {
        "native_publisher_required"
    } else if !manifest.host_supported(&policy.host_version) {
        "host_version"
    } else {
        "supported"
    };
    Ok(Preview {
        manifest: canonical_manifest(manifest).map_err(Rejection::Internal)?,
        digest,
        signer,
        compatibility,
        host_version: policy.host_version.to_string(),
        host_identity: policy.host_identity.to_string(),
        can_force: compatibility == "host_version" && policy.forced_host.is_some(),
    })
}

fn list_views(rows: Vec<Release>, policy: &HostPolicy) -> Result<Vec<Installed>, Error> {
    rows.into_iter()
        .map(|record| {
            let manifest: Manifest = serde_json::from_str(&record.manifest)
                .map_err(|error| Error::Decode(Box::new(error)))?;
            if manifest.identity() != (record.code.as_str(), record.version.as_str()) {
                return Err(Error::Protocol(
                    "Stored plugin manifest contradicts the release identity".to_owned(),
                ));
            }
            if !digest(&record.signer)
                || !digest(&record.digest)
                || record
                    .forced_host
                    .as_ref()
                    .is_some_and(|host| !digest(host))
            {
                return Err(Error::Protocol(
                    "Stored plugin release fingerprint is malformed".to_owned(),
                ));
            }
            release_view(record, &manifest, policy)
                .map_err(|_| Error::Protocol("Could not encode plugin release metadata".to_owned()))
        })
        .collect()
}

pub async fn inventory_view(
    connection: &mut PgConnection,
    policy: &HostPolicy,
) -> Result<Vec<Installed>, Error> {
    list_views(inventory_rows(connection).await?, policy)
}

#[derive(Serialize)]
pub struct Detail {
    code: String,
    pub releases: Vec<Installed>,
    events: Vec<HistoryEvent>,
}

#[derive(Deserialize, Serialize)]
struct HistoryEvent {
    version: String,
    operation: String,
    occurred_at: DateTime<Utc>,
    forced: bool,
}

pub async fn detail_view(
    connection: &mut PgConnection,
    policy: &HostPolicy,
    code: String,
) -> Result<Option<Detail>, Error> {
    let releases = list_views(release_rows(connection, &code).await?, policy)?;
    if releases.is_empty() {
        return Ok(None);
    }
    let events = event_rows(connection, &code).await?;
    Ok(Some(Detail {
        code,
        releases,
        events,
    }))
}

#[derive(Clone, Copy)]
pub enum Withdrawal {
    Deactivate,
    Remove,
}

impl Withdrawal {
    pub fn operation(self) -> &'static str {
        match self {
            Self::Deactivate => "deactivate",
            Self::Remove => "remove",
        }
    }

    fn action(self) -> Action {
        match self {
            Self::Deactivate => Action::Deactivate,
            Self::Remove => Action::Remove,
        }
    }
}

#[derive(Clone)]
pub struct CatalogueRevocations {
    pub(super) url: String,
    pub(super) key: String,
    pub(super) directory: PathBuf,
}

impl CatalogueRevocations {
    pub fn from_distribution() -> Self {
        Self {
            url: std::env::var("PLUGIN_CATALOG_REMOTE_URL").unwrap_or_default(),
            key: std::env::var("PLUGIN_CATALOG_REMOTE_PUBLIC_KEY").unwrap_or_default(),
            directory: std::env::var_os("PLUGIN_CATALOG_DIRECTORY")
                .map_or_else(|| PathBuf::from("/data/plugins/catalog"), PathBuf::from),
        }
    }

    pub async fn revoked(&self, digest: String) -> Result<bool, Rejection> {
        self.cached().await.map(|revoked| revoked.contains(&digest))
    }

    pub(super) async fn cached(&self) -> Result<HashSet<String>, Rejection> {
        if self.url.is_empty() && self.key.is_empty() {
            return Ok(HashSet::new());
        }
        let policy = self.clone();
        // Never install against an invalid configured watermark. A missing cache
        // is the normal first-use case, while an expired signed cache still binds old revocations.
        tokio::task::spawn_blocking(move || {
            cached_revocations(&policy.url, &policy.key, &policy.directory)
                .map(|digests| digests.into_iter().collect())
        })
        .await
        .map_err(|_| Rejection::Unavailable("catalogue cache verification did not complete"))?
        .map_err(Rejection::Unavailable)
    }
}

pub struct LockedInstallation<'a, 'tx> {
    pub(super) transaction: &'a mut Transaction<'tx, Postgres>,
}

impl<'a, 'tx> LockedInstallation<'a, 'tx> {
    pub async fn acquire(
        transaction: &'a mut Transaction<'tx, Postgres>,
    ) -> Result<Self, Rejection> {
        registry::lock(transaction)
            .await
            .map_err(|error| Rejection::Storage("lock registry", error))?;
        Ok(Self { transaction })
    }

    pub fn connection(&mut self) -> &mut PgConnection {
        self.transaction
    }

    pub async fn withdraw(
        self,
        user_id: i32,
        policy: &HostPolicy,
        code: &str,
        version: &str,
        withdrawal: Withdrawal,
    ) -> Result<Installed, Rejection> {
        let action = withdrawal.action();
        let admission = registry::prepare_change(self.transaction, code, version, action)
            .await
            .map_err(|error| storage("admit plugin withdrawal", error))?;
        let manifest: Manifest = serde_json::from_str(&admission.record.manifest)
            .map_err(|_| Rejection::Internal("decode stored plugin manifest"))?;
        let services = supports_stored_presets(&admission.record, &manifest, policy);
        if manifest.identity() != (code, version)
            || !(manifest.contains_only_wasm_documents()
                || manifest.is_wasm_preview_family()
                || manifest.contains_only_service_presets()
                || manifest.contains_only_data_templates()
                || manifest.contains_only_native_providers()
                || manifest.contains_http_file_protocols())
        {
            return Err(Rejection::Invalid("invalid_bundle"));
        }
        let actor = Actor {
            user_id: Some(user_id),
            host_version: policy.host_version.to_string(),
            host_identity: policy.host_identity.to_string(),
            host_revision: policy.host_revision.to_string(),
        };
        // Withdrawal never runs or serves an archive. Permit it even for a
        // revoked digest or a retired publisher key, and keep their tombstone.
        let updated = registry::store_change(
            self.transaction,
            &actor,
            code,
            version,
            action,
            admission,
            RegistryConfirmation::Apply { forced: false },
        )
        .await
        .map_err(|error| storage("store withdrawal and receipt", error))?;
        let updated: Release = serde_json::from_value(updated)
            .map_err(|_| Rejection::Internal("decode withdrawal receipt"))?;
        if updated.active {
            return Err(Rejection::Internal("withdrawn plugin remained selected"));
        }
        let preview = catalogue_preview(
            policy,
            &manifest,
            updated.digest,
            updated.signer,
            updated.revoked,
            services,
        )?;
        let forced = updated.forced_host.is_some()
            && updated.forced_host.as_deref() == policy.forced_host.as_deref();
        Ok(Installed {
            preview,
            installed: updated.installed,
            selected: false,
            active: false,
            forced,
        })
    }

    pub async fn install(
        self,
        user_id: i32,
        policy: &HostPolicy,
        revocations: &CatalogueRevocations,
        candidate: Candidate,
        confirmation: Confirmation,
    ) -> Result<Installed, Rejection> {
        let Candidate {
            verified,
            preview,
            archive,
        } = candidate;
        if confirmation.digest != preview.digest {
            return Err(Rejection::Conflict("preview_changed"));
        }
        let development = policy.forced_host.is_some();
        if confirmation.force && !development {
            return Err(Rejection::Forbidden("force_forbidden"));
        }
        let forced = preview.compatibility == "host_version";
        if preview.compatibility != "supported"
            && !(confirmation.force
                && preview.can_force
                && confirmation.host_identity == preview.host_identity)
        {
            return Err(Rejection::Conflict(preview.compatibility));
        }
        let (code, version) = verified.parsed.identity();
        if development && code == "sample.drawing" {
            return Err(Rejection::Conflict("development_sample"));
        }
        let install = Install {
            code: code.to_owned(),
            version: version.to_owned(),
            digest: preview.digest.clone(),
            signer: preview.signer.clone(),
            manifest: serde_json::to_string(&preview.manifest)
                .map_err(|_| Rejection::Internal("encode plugin manifest"))?,
            presets: serde_json::to_string(&verified.presets)
                .map_err(|_| Rejection::Internal("encode validated Service presets"))?,
            forced_host: forced.then(|| preview.host_identity.clone()),
        };
        let actor = Actor {
            user_id: Some(user_id),
            host_version: preview.host_version.clone(),
            host_revision: policy.host_revision.to_string(),
            host_identity: preview.host_identity.clone(),
        };
        let admission = registry::prepare_install(self.transaction, &install)
            .await
            .map_err(|error| storage("admit installation", error))?;
        if revocations.revoked(install.digest.clone()).await? {
            return Err(Rejection::Conflict("revoked"));
        }
        let installed =
            registry::store_install(self.transaction, &actor, install, archive, admission)
                .await
                .map_err(|error| storage("store release and receipt", error))?;
        Ok(Installed {
            installed: installed
                .get("installed")
                .and_then(Value::as_bool)
                .ok_or(Rejection::Internal("read installation receipt"))?,
            selected: installed
                .get("active")
                .and_then(Value::as_bool)
                .ok_or(Rejection::Internal("read installation selection"))?,
            active: false,
            forced,
            preview,
        })
    }
}

fn database_failure(stage: &'static str, error: &Error) -> Value {
    // Keep driver classes and SQLSTATE. Messages, constraint details and server
    // query context can carry archive values or connection configuration.
    let (kind, state) = if let Some(pg) = error.as_database_error() {
        ("postgres", pg.code().map(|state| state.into_owned()))
    } else {
        let kind = match error {
            Error::Io(_) => "io",
            Error::PoolTimedOut => "pool_timeout",
            Error::PoolClosed => "pool_closed",
            Error::Protocol(_) => "protocol",
            _ => "driver",
        };
        (kind, None)
    };
    json!({"stage": stage, "kind": kind, "sqlstate": state})
}

fn save_diagnostic(directory: &Path, operation: &str, payload: &Value) -> io::Result<()> {
    match fs::DirBuilder::new().mode(0o700).create(directory) {
        Ok(()) => (),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
        Err(error) => return Err(error),
    }
    let metadata = directory.symlink_metadata()?;
    if !metadata.is_dir() {
        return Err(io::Error::other("invalid diagnostic directory"));
    }
    if metadata.permissions().mode() & 0o777 != 0o700 {
        fs::set_permissions(directory, fs::Permissions::from_mode(0o700))?;
    }
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(io::Error::other)?
        .as_micros();
    let prefix = format!("plugin-{operation}-");
    let mut output = tempfile::Builder::new()
        .prefix(&format!("{prefix}{timestamp:020}-"))
        .suffix(".json")
        .permissions(fs::Permissions::from_mode(0o600))
        .tempfile_in(directory)?;
    serde_json::to_writer(&mut output, payload)?;
    output.write_all(b"\n")?;
    output.as_file().sync_all()?;
    let (_, current) = output.keep()?;
    fs::File::open(directory)?.sync_all()?;
    let mut previous: Vec<_> = fs::read_dir(directory)?
        .filter_map(Result::ok)
        .filter(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            name.starts_with(&prefix) && name.ends_with(".json") && entry.path() != current
        })
        .collect();
    previous.sort_unstable_by_key(|entry| std::cmp::Reverse(entry.file_name()));
    for entry in previous.into_iter().skip(99) {
        match fs::remove_file(entry.path()) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            result => result?,
        }
    }
    Ok(())
}

/// Keep infrastructure failures outside the SQL transaction and telemetry.
pub async fn record_failure(
    primary: &Rejection,
    rollback: Option<&Error>,
    file: &'static str,
    line: u32,
) {
    record_operation_failure("install", primary, rollback, file, line).await;
}

pub async fn record_operation_failure(
    operation: &'static str,
    primary: &Rejection,
    rollback: Option<&Error>,
    file: &'static str,
    line: u32,
) {
    let (cause, status) = match primary {
        Rejection::Storage(stage, error) => (database_failure(stage, error), 500),
        Rejection::Internal(reason) => (
            json!({"stage": operation, "kind": "internal", "reason": reason}),
            500,
        ),
        Rejection::Unavailable(reason) => (
            json!({"stage": "check signed catalogue", "kind": "catalogue", "reason": reason}),
            503,
        ),
        Rejection::Conflict(reason) if rollback.is_some() => (
            json!({"stage": operation, "kind": "policy", "reason": reason}),
            409,
        ),
        Rejection::Forbidden(reason) if rollback.is_some() => (
            json!({"stage": operation, "kind": "policy", "reason": reason}),
            403,
        ),
        Rejection::Activation(stage, reason) => (
            json!({"stage": stage, "kind": "qualification", "reason": reason}),
            409,
        ),
        _ => return,
    };
    let cleanup = rollback.map(|failure| database_failure("rollback plugin operation", failure));
    let payload = json!({
        "command": format!("plugin.{operation}"), "status": status, "cause": cause, "cleanup": cleanup,
        "locations": [{"file": file, "line": line}, {"file": file!(), "line": line!()}],
    });
    let diagnostic = payload.clone();
    match tokio::task::spawn_blocking(move || {
        save_diagnostic(
            Path::new("/data/update-diagnostics"),
            operation,
            &diagnostic,
        )
    })
    .await
    {
        Ok(Ok(())) => (),
        Ok(Err(error)) => eprintln!(
            "Plugin operation diagnostic storage failed ({:?}); {payload}",
            error.kind()
        ),
        Err(_) => eprintln!("Plugin operation diagnostic writer did not complete; {payload}"),
    }
}
