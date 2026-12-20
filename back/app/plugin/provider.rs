//! Effective Provider definitions are signed data, never Python entry points.

use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    path::PathBuf,
    sync::{Arc, OnceLock},
};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::{FromRow, PgConnection};
use url::Url;
use uuid::Uuid;

use super::{
    archive::{self, VerifiedArchive},
    catalogue::{VerifiedIndex, cache::CatalogueCache},
    manifest::Manifest,
};

#[derive(Clone)]
pub(crate) struct ProviderPolicy {
    pub(super) publishers: BTreeMap<String, String>,
    pub(super) executable: BTreeSet<String>,
    pub(super) host_version: String,
    pub(super) host_identity: String,
    pub(super) revision: String,
    pub(super) is_dev: bool,
    pub(super) catalogue_directory: PathBuf,
    pub(super) sample_directory: PathBuf,
    pub(super) python_packages: Option<Arc<BTreeMap<String, String>>>,
    pub(super) python_digests: Option<Arc<BTreeSet<String>>>,
    pub(super) catalogue: Option<Arc<CatalogueCache>>,
}

impl ProviderPolicy {
    pub(crate) fn from_env() -> Result<&'static Self, &'static str> {
        static POLICY: OnceLock<Result<ProviderPolicy, &'static str>> = OnceLock::new();
        POLICY
            .get_or_init(Self::read_env)
            .as_ref()
            .map_err(|error| *error)
    }

    fn read_env() -> Result<Self, &'static str> {
        let env_label = env::var("APP_ENV").unwrap_or_else(|_| "prod".into());
        let version = read_build_value("/opt/galaris-version", "development");
        let revision = read_build_value("/opt/galaris-revision", "unknown");
        let publishers = setting_json("PLUGIN_TRUSTED_PUBLISHERS")?;
        let executable = setting_json("PLUGIN_EXECUTABLE_PUBLISHERS")?;
        let catalogue_origin = env::var("PLUGIN_CATALOG_REMOTE_URL").unwrap_or_default();
        let catalogue_key = env::var("PLUGIN_CATALOG_REMOTE_PUBLIC_KEY").unwrap_or_default();
        let catalogue_directory = env::var_os("PLUGIN_CATALOG_DIRECTORY")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/data/plugins/catalog"));
        let catalogue = if catalogue_origin.is_empty() && catalogue_key.is_empty() {
            None
        } else {
            let origin =
                Url::parse(&catalogue_origin).map_err(|_| "Invalid plugin catalogue origin")?;
            if origin.scheme() != "https" || !usable_url(&origin) {
                return Err("Invalid plugin catalogue origin");
            }
            let mut key = [0; 32];
            hex::decode_to_slice(&catalogue_key, &mut key)
                .map_err(|_| "Invalid plugin catalogue key")?;
            Some(Arc::new(CatalogueCache::new(
                &catalogue_directory,
                &catalogue_origin,
                key,
            )))
        };
        let session = Uuid::new_v4().simple().to_string();
        let identity_revision = if (40..=64).contains(&revision.len())
            && revision
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            &revision
        } else {
            &session
        };
        let host_identity = hex::encode(Sha256::digest(format!(
            "{env_label}:{version}:{identity_revision}"
        )));
        Ok(Self {
            publishers,
            executable,
            host_version: version,
            host_identity,
            revision,
            is_dev: env_label == "dev",
            catalogue_directory,
            sample_directory: PathBuf::from("/app/plugins/sample"),
            python_packages: None,
            python_digests: None,
            catalogue,
        })
    }

    pub(super) async fn watermark(&self) -> Result<Option<VerifiedIndex>, sqlx::Error> {
        let Some(cache) = self.catalogue.clone() else {
            return Ok(None);
        };
        let accepted = tokio::task::spawn_blocking(move || cache.load())
            .await
            .map_err(|_| sqlx::Error::Protocol("Plugin watermark read interrupted".into()))?
            .map_err(|_| {
                sqlx::Error::Protocol("Plugin watermark is unreadable or invalid".into())
            })?;
        // A configured remote authority must not be bypassed on a Rust
        // cutover that forgot to mount the last watermark established by Python.
        accepted.map(Some).ok_or_else(|| {
            sqlx::Error::Protocol("Configured plugin watermark is unavailable".into())
        })
    }

    pub(super) fn allowed(&self, code: &str) -> bool {
        code.split_once('.')
            .is_some_and(|(publisher, _)| self.executable.contains(publisher))
    }

    pub(super) fn forced(&self, forced_host: Option<&str>) -> bool {
        self.is_dev && forced_host == Some(self.host_identity.as_str())
    }
}

fn read_build_value(path: &str, fallback: &str) -> String {
    fs::read_to_string(path)
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| fallback.to_owned())
}

fn setting_json<T: serde::de::DeserializeOwned + Default>(name: &str) -> Result<T, &'static str> {
    match env::var(name) {
        Err(env::VarError::NotPresent) => Ok(T::default()),
        Ok(value) if value.trim().is_empty() => Ok(T::default()),
        Ok(value) => serde_json::from_str(&value).map_err(|_| "Invalid plugin publisher policy"),
        Err(env::VarError::NotUnicode(_)) => Err("Invalid plugin publisher policy"),
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Authentication {
    ApiKey,
    OptionalApiKey,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Protocol {
    ChatCompletions,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct WireDefinition {
    base_url: String,
    auth_type: Authentication,
    protocol: Protocol,
    #[serde(default)]
    aliases: Vec<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub(crate) struct ProviderDeclaration {
    pub code: String,
    pub display_name: String,
    pub base_url: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<String>,
    pub auth_type: Authentication,
    pub digest: String,
}

impl ProviderDeclaration {
    pub(crate) fn requires_api_key(&self) -> bool {
        self.auth_type == Authentication::ApiKey
    }

    /// Configuration lookup only. An alias never authorizes forwarding a
    /// credential or choosing the destination of a provider request.
    pub(crate) fn matches_endpoint(&self, configured: &str) -> bool {
        self.matches_normalized(&normalize_endpoint(configured))
    }

    fn matches_normalized(&self, configured: &str) -> bool {
        !configured.is_empty()
            && std::iter::once(&self.base_url)
                .chain(&self.aliases)
                .any(|endpoint| normalize_endpoint(endpoint) == configured)
    }

    pub(super) fn from_member(code: &str, label: &str, digest: &str, bytes: &[u8]) -> Option<Self> {
        let definition: WireDefinition = serde_json::from_slice(bytes).ok()?;
        let Protocol::ChatCompletions = definition.protocol;
        (definition.aliases.len() <= 16
            && provider_endpoint(&definition.base_url).is_some()
            && definition.aliases.iter().all(|alias| {
                provider_endpoint(alias)
                    .is_some_and(|url| url.host_str().is_some_and(|host| !host.contains('*')))
            }))
        .then(|| Self {
            code: code.to_owned(),
            display_name: label.to_owned(),
            base_url: definition.base_url,
            aliases: definition.aliases,
            auth_type: definition.auth_type,
            digest: digest.to_owned(),
        })
    }
}

fn provider_endpoint(value: &str) -> Option<Url> {
    if value.chars().count() > 500 {
        return None;
    }
    let url = Url::parse(value).ok()?;
    let scheme_allowed = match url.scheme() {
        "https" => true,
        "http" => matches!(url.host_str(), Some("127.0.0.1" | "[::1]")),
        _ => false,
    };
    (scheme_allowed
        && usable_url(&url)
        && url.as_str().trim_end_matches('/') == value.trim_end_matches('/'))
    .then_some(url)
}

fn normalize_endpoint(value: &str) -> String {
    // Python str.strip also recognizes the four ASCII record separators.
    value
        .trim_matches(|c: char| c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c))
        .trim_end_matches('/')
        .to_lowercase()
}

fn usable_url(url: &Url) -> bool {
    url.host().is_some()
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none()
}

#[derive(FromRow)]
pub(super) struct StoredMetadata {
    pub id: i32,
    pub code: String,
    pub version: String,
    pub signer: String,
    pub digest: String,
    pub manifest: String,
    pub installed: bool,
    pub active: bool,
    pub revoked: bool,
    pub forced_host: Option<String>,
}

pub(super) const RELEASE_FIELDS: &str =
    "id, code, version, signer, digest, manifest, installed, active, revoked, forced_host";

impl StoredMetadata {
    pub(super) fn manifest(&self) -> Option<Manifest> {
        let mut manifest: Manifest = serde_json::from_str(&self.manifest).ok()?;
        (manifest.normalize() && manifest.code == self.code && manifest.version == self.version)
            .then_some(manifest)
    }

    pub(super) async fn verify(
        &self,
        db: &mut PgConnection,
        policy: &ProviderPolicy,
        active_only: bool,
    ) -> Result<Option<VerifiedArchive>, sqlx::Error> {
        let mut verified = None;
        Self::verify_selected(db, policy, active_only, &[self], |_, bundle| {
            verified = Some(bundle);
        })
        .await?;
        Ok(verified)
    }

    /// Re-read signed bytes and the latest activation event at every use.
    /// A batch holds at most four compressed archives (8 MiB). Decode and
    /// consume them one at a time, in the caller's original selection order.
    pub(super) async fn verify_selected(
        db: &mut PgConnection,
        policy: &ProviderPolicy,
        active_only: bool,
        rows: &[&Self],
        mut accept: impl FnMut(i32, VerifiedArchive) + Send,
    ) -> Result<(), sqlx::Error> {
        for batch in rows.chunks(4) {
            let ids: Vec<_> = batch.iter().map(|row| row.id).collect();
            let mut archives: Vec<(i32, Vec<u8>)> = sqlx::query_as(
                "SELECT r.id,r.archive FROM public.plugin_releases r
                 WHERE r.id=ANY($1) AND r.installed AND NOT r.revoked AND (NOT $2 OR
                     (r.active AND 'activated' = (
                         SELECT operation FROM public.plugin_events WHERE release_id = r.id
                             AND operation <> 'activation_error' ORDER BY id DESC LIMIT 1
                     ))
                 ) AND octet_length(r.archive) <= $3",
            )
            .bind(ids)
            .bind(active_only)
            .bind(archive::MAX_UPLOAD_BYTES as i32)
            .fetch_all(&mut *db)
            .await?;
            for row in batch {
                let Some(index) = archives.iter().position(|(id, _)| *id == row.id) else {
                    continue;
                };
                let Some(expected) = row.manifest() else {
                    continue;
                };
                let (_, bytes) = archives.swap_remove(index);
                let publishers = policy.publishers.clone();
                let bundle = tokio::task::spawn_blocking(move || archive::read(&bytes, &publishers).ok())
                    .await
                    .map_err(|_| sqlx::Error::Protocol("Signed provider verification interrupted".into()))?;
                if let Some(bundle) = bundle
                    && bundle.digest == row.digest
                    && bundle.signer == row.signer
                    && bundle.manifest == expected
                {
                    accept(row.id, bundle);
                }
            }
        }
        Ok(())
    }
}

/// Read effective profiles from committed selection and exact signed bytes.
/// A withdrawal needs no notification or cache invalidation to be visible.
pub(crate) async fn list(
    db: &mut PgConnection,
    policy: &ProviderPolicy,
) -> Result<Vec<ProviderDeclaration>, sqlx::Error> {
    effective(db, policy, None, None).await
}

/// Identity is the signed contribution code, never a guess based on an endpoint.
pub(crate) async fn resolve(
    db: &mut PgConnection,
    policy: &ProviderPolicy,
    code: &str,
) -> Result<Option<ProviderDeclaration>, sqlx::Error> {
    let mut profiles = effective(db, policy, Some(code), None).await?;
    if profiles.len() > 1 {
        return Err(sqlx::Error::Protocol(
            "Ambiguous signed provider code".into(),
        ));
    }
    Ok(profiles.pop())
}

#[derive(Debug, Eq, PartialEq)]
pub(crate) enum EndpointMatch {
    Absent,
    Unique(ProviderDeclaration),
    Ambiguous,
}

/// Match a legacy configured endpoint to an effective signed declaration
/// without guessing authority from a label or choosing between two claims.
pub(crate) async fn match_endpoint(
    db: &mut PgConnection,
    policy: &ProviderPolicy,
    endpoint: &str,
) -> Result<EndpointMatch, sqlx::Error> {
    let endpoint = normalize_endpoint(endpoint);
    if endpoint.is_empty() {
        return Ok(EndpointMatch::Absent);
    }
    let mut matched = effective(db, policy, None, None)
        .await?
        .into_iter()
        .filter(|profile| profile.matches_normalized(&endpoint));
    let Some(profile) = matched.next() else {
        return Ok(EndpointMatch::Absent);
    };
    Ok(if matched.next().is_none() {
        EndpointMatch::Unique(profile)
    } else {
        EndpointMatch::Ambiguous
    })
}

/// Hold inside a real transaction across definition resolution and the
/// dependent configuration or execution admission. Plugin mutations take
/// the matching exclusive transaction lock used by the Python registry.
pub(crate) async fn fence(db: &mut PgConnection) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock_shared(hashtextextended('plugin-releases',0))")
        .execute(db)
        .await?;
    Ok(())
}

pub(super) async fn effective(
    db: &mut PgConnection,
    policy: &ProviderPolicy,
    code: Option<&str>,
    exclude_plugin: Option<&str>,
) -> Result<Vec<ProviderDeclaration>, sqlx::Error> {
    if policy.executable.is_empty() {
        return Ok(Vec::new());
    }
    let statement = format!(
        "SELECT {RELEASE_FIELDS} FROM public.plugin_releases
         WHERE active AND installed AND NOT revoked AND ($1::text IS NULL OR
             code = $1 OR starts_with($1, code || '.'))
         AND ($2::text IS NULL OR code <> $2)
         AND split_part(code,'.',1) = ANY($3) ORDER BY code",
    );
    let selected: Vec<StoredMetadata> = sqlx::query_as(&statement)
        .bind(code)
        .bind(exclude_plugin)
        .bind(policy.executable.iter().cloned().collect::<Vec<_>>())
        .fetch_all(&mut *db)
        .await?;
    if selected.is_empty() {
        return Ok(Vec::new());
    }
    let watermark = match policy.watermark().await {
        Ok(watermark) => watermark,
        Err(_) => {
            tracing::warn!(
                "Withholding signed providers because the catalogue watermark is unavailable"
            );
            return Ok(Vec::new());
        }
    };
    let candidates: Vec<_> = selected.iter().filter(|row| {
        row.manifest().is_some_and(|manifest| {
            manifest.native_providers()
                && (manifest.host_supported(&policy.host_version)
                    || policy.forced(row.forced_host.as_deref()))
                && !watermark.as_ref().is_some_and(|index| index.is_revoked(&row.digest))
                && code.is_none_or(|code| {
                    manifest.provider_members()
                        .is_some_and(|mut members| members.any(|item| item.code == code))
                })
        })
    }).collect();
    let mut profiles = Vec::new();
    StoredMetadata::verify_selected(db, policy, true, &candidates, |_, bundle| {
        profiles.extend(bundle.providers);
    })
    .await?;
    if let Some(code) = code {
        profiles.retain(|item| item.code == code);
    }
    Ok(profiles)
}
