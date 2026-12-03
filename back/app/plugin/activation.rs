//! Commit signed plugin selections after the contribution owner qualifies the archive.

use std::{fs::File, io::Read, time::Duration};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use galaris_database::{PgConnection, Row, query, query_scalar};
use galaris_runtime_protocol::http_transport;
use reqwest::{Client, header::HeaderValue};
use serde::Deserialize;
use serde_json::json;

use crate::{
    admin::{
        CatalogueRevocations, Installed, LockedInstallation, Preview, Rejection,
        record_operation_failure, storage,
    },
    bundles::{MAX_UPLOAD_BYTES, VerifiedArchive},
    document_projection::HostPolicy,
    file_projection,
    manifest::{Manifest, canonical_manifest, namespaced_code, version},
    preview_projection, provider_projection, public_key,
    registry::{self, Action, Actor, ChangeAdmission, Confirmation},
    registry_read::{StoredArchive, verified_archive},
    service_projection, sha256,
};

const BROWSER_ENDPOINT: &str = "http://browser-executor:3000/v1/qualify-plugin-module";
const BROWSER_CREDENTIAL: &str = "/run/galaris-browser/token";
const RESPONSE_LIMIT: usize = 1024;
const CREDENTIAL_LIMIT: u64 = 4096;

#[derive(Clone)]
pub struct Chromium(Client);

#[derive(Deserialize)]
struct Qualification {
    qualified: bool,
}

impl Chromium {
    pub fn from_distribution() -> Result<Self, String> {
        http_transport::client_builder()
            .connect_timeout(Duration::from_secs(3))
            .timeout(Duration::from_secs(10))
            .build()
            .map(Self)
            .map_err(|_| "Could not initialize Chromium qualification client".into())
    }

    async fn qualify(&self, modules: Vec<Vec<u8>>) -> Result<(), &'static str> {
        let token = tokio::task::spawn_blocking(|| {
            let file = File::open(BROWSER_CREDENTIAL)
                .map_err(|_| "shared Chromium credential unavailable")?;
            let mut raw = String::new();
            file.take(CREDENTIAL_LIMIT + 1)
                .read_to_string(&mut raw)
                .map_err(|_| "shared Chromium credential unreadable")?;
            if raw.len() as u64 > CREDENTIAL_LIMIT || raw.trim().chars().count() < 32 {
                return Err("shared Chromium credential invalid");
            }
            let mut header = HeaderValue::from_str(raw.trim())
                .map_err(|_| "shared Chromium credential invalid")?;
            header.set_sensitive(true);
            Ok(header)
        })
        .await
        .map_err(|_| "shared Chromium credential could not be loaded")??;
        tokio::time::timeout(Duration::from_secs(15), async {
            for source in modules {
                let mut response = self
                    .0
                    .post(BROWSER_ENDPOINT)
                    .header("x-galaris-browser-token", token.clone())
                    .json(&json!({"source_base64": STANDARD.encode(source)}))
                    .send()
                    .await
                    .map_err(|_| "Chromium qualification transport failed")?;
                let status = response.status();
                if !status.is_success() {
                    return Err(match status.as_u16() {
                        401 => "Chromium credential rejected",
                        422 => "Chromium could not load the signed document module",
                        503 => "Chromium qualification unavailable",
                        _ => "Chromium qualification request failed",
                    });
                }
                if response
                    .content_length()
                    .is_some_and(|length| length > RESPONSE_LIMIT as u64)
                {
                    return Err("Chromium qualification response too large");
                }
                let mut body = Vec::new();
                while let Some(chunk) = response
                    .chunk()
                    .await
                    .map_err(|_| "Chromium response interrupted")?
                {
                    if chunk.len() > RESPONSE_LIMIT - body.len() {
                        return Err("Chromium qualification response too large");
                    }
                    body.extend_from_slice(&chunk);
                }
                match serde_json::from_slice::<Qualification>(&body) {
                    Ok(result) if result.qualified => (),
                    _ => return Err("Chromium did not confirm module qualification"),
                }
            }
            Ok(())
        })
        .await
        .map_err(|_| "Chromium qualification deadline elapsed")?
    }
}

pub fn valid_release_path(code: &str, release_version: &str) -> bool {
    namespaced_code(code) && version(release_version).is_some()
}

enum Decision {
    Effective,
    Promote,
    Failed(Rejection),
}

pub struct Prepared<'a, 'tx> {
    locked: LockedInstallation<'a, 'tx>,
    admission: ChangeAdmission,
    code: String,
    version: String,
    host_revision: String,
    preview: Preview,
    forced: bool,
    decision: Decision,
}

impl<'a, 'tx> LockedInstallation<'a, 'tx> {
    pub async fn prepare_activation(
        mut self,
        policy: &HostPolicy,
        revocations: &CatalogueRevocations,
        chromium: &Chromium,
        code: &str,
        release_version: &str,
        expected_host: &str,
        validate_formats: fn(&[String], &[String]) -> Result<(), &'static str>,
        validate_files: file_projection::Validate,
        validate_providers: provider_projection::Validate,
    ) -> Result<Prepared<'a, 'tx>, Rejection> {
        let admission =
            registry::prepare_change(self.transaction, code, release_version, Action::Activate)
                .await
                .map_err(|error| storage("admit activation", error))?;
        let record = &admission.record;
        if revocations.revoked(record.digest.clone()).await? {
            return Err(Rejection::Conflict("revoked"));
        }
        let manifest: Manifest = serde_json::from_str(&record.manifest)
            .map_err(|_| Rejection::Internal("decode stored plugin manifest"))?;
        let publisher = code
            .split_once('.')
            .map(|(publisher, _)| publisher)
            .unwrap_or_default();
        if !policy
            .publishers
            .get(publisher)
            .and_then(|value| public_key(value))
            .is_some_and(|key| sha256(&key) == record.signer)
        {
            return Err(Rejection::Conflict("untrusted_publisher"));
        }
        if manifest.legacy_executable() {
            return Err(Rejection::Conflict("legacy_executable"));
        }
        let document = manifest.contains_only_wasm_documents();
        let files = manifest.contains_http_file_protocols();
        let previews = manifest.is_wasm_preview_family();
        let templates = manifest.contains_only_data_templates();
        let providers = manifest.contains_only_native_providers();
        if manifest.identity() != (code, release_version)
            || !(document
                || files
                || previews
                || templates
                || providers
                || manifest.contains_only_service_presets())
        {
            return Err(Rejection::Invalid("invalid_bundle"));
        }
        if (document || files || previews || providers) && !policy.executable.contains(publisher) {
            return Err(Rejection::Conflict("native_publisher_required"));
        }
        let forced = !manifest.host_supported(&policy.host_version);
        if forced
            && !(record.forced_host.is_some()
                && record.forced_host.as_deref() == policy.forced_host.as_deref()
                && expected_host == policy.host_identity.as_ref())
        {
            return Err(Rejection::Conflict("host_version"));
        }
        let preview = Preview {
            manifest: canonical_manifest(&manifest).map_err(Rejection::Internal)?,
            digest: record.digest.clone(),
            signer: record.signer.clone(),
            compatibility: if forced { "host_version" } else { "supported" },
            host_version: policy.host_version.to_string(),
            host_identity: policy.host_identity.to_string(),
            can_force: forced && policy.forced_host.is_some(),
        };
        // A standalone activation does not implicitly withdraw other
        // contribution families from the same plugin's selected release.
        if let Some((previous, _)) = admission.previous.as_ref()
            && *previous != record.id
        {
            let old_manifest: String =
                query_scalar("SELECT manifest FROM public.plugin_releases WHERE id = $1")
                    .bind(previous)
                    .fetch_one(&mut **self.transaction)
                    .await
                    .map_err(|error| Rejection::Storage("read preceding selection", error))?;
            let old: Manifest = serde_json::from_str(&old_manifest)
                .map_err(|_| Rejection::Internal("decode preceding plugin manifest"))?;
            let drops_templates = old.template_codes().next().is_some()
                && manifest.template_codes().next().is_none();
            let drops_presets = old.preset_codes().next().is_some()
                && manifest.preset_codes().next().is_none();
            if (document && !old.contains_only_wasm_documents())
                || (files && !old.contains_http_file_protocols())
                || (previews && (!old.is_wasm_preview_family() || drops_templates || drops_presets))
                || (templates && !old.contains_only_data_templates())
                || (providers && !old.contains_only_native_providers())
                || (!document
                    && !files
                    && !previews
                    && !templates
                    && !providers
                    && !old.contains_only_service_presets())
            {
                return Err(Rejection::Invalid("invalid_bundle"));
            }
        }
        let decision = match self
            .qualify_activation(
                policy,
                revocations,
                chromium,
                &admission,
                code,
                validate_formats,
                validate_files,
                validate_providers,
            )
            .await
        {
            Ok(decision) => decision,
            Err(error @ Rejection::Activation(..)) => Decision::Failed(error),
            Err(infrastructure) => return Err(infrastructure),
        };
        Ok(Prepared {
            locked: self,
            admission,
            preview,
            forced,
            decision,
            code: code.to_owned(),
            version: release_version.to_owned(),
            host_revision: policy.host_revision.to_string(),
        })
    }

    async fn qualify_activation(
        &mut self,
        policy: &HostPolicy,
        revocations: &CatalogueRevocations,
        chromium: &Chromium,
        admission: &ChangeAdmission,
        code: &str,
        validate_formats: fn(&[String], &[String]) -> Result<(), &'static str>,
        validate_files: file_projection::Validate,
        validate_providers: provider_projection::Validate,
    ) -> Result<Decision, Rejection> {
        let record = &admission.record;
        let stored = query(
            "SELECT archive, code, version, signer, manifest FROM public.plugin_releases
             WHERE id = $1 AND digest = $2 AND installed AND NOT revoked AND octet_length(archive) <= $3",
        ).bind(record.id).bind(&record.digest).bind(MAX_UPLOAD_BYTES as i32)
            .try_map(|row| Ok(StoredArchive {
                bytes: row.try_get("archive")?, code: row.try_get("code")?, version: row.try_get("version")?,
                signer: row.try_get("signer")?, manifest: row.try_get("manifest")?,
            }))
            .fetch_optional(&mut **self.transaction).await
            .map_err(|error| Rejection::Storage("read candidate archive", error))?
            .ok_or(Rejection::Activation("verify archive", "stored archive absent or oversized"))?;
        let digest = record.digest.clone();
        let publishers = policy.publishers.clone();
        let bundle = tokio::task::spawn_blocking(move || {
            let bundle = verified_archive(&stored, &digest, &publishers).map_err(|_| {
                Rejection::Activation(
                    "verify archive",
                    "stored archive no longer matches signed release",
                )
            })?;
            if bundle.parsed.contains_only_wasm_documents() {
                bundle
                    .qualify_wasm()
                    .map_err(|reason| Rejection::Activation("qualify WASM codec", reason))?;
            }
            if bundle.parsed.is_wasm_preview_family() {
                bundle.qualify_wasm().map_err(|reason| {
                    Rejection::Activation("qualify WASM preview converter", reason)
                })?;
            }
            Ok::<_, Rejection>(bundle)
        })
        .await
        .map_err(|_| Rejection::Internal("archive qualification did not complete"))??;

        let current: Option<String> = if record.active {
            query_scalar(
                "SELECT operation FROM public.plugin_events WHERE release_id = $1 AND operation <> 'activation_error'
                 ORDER BY id DESC LIMIT 1",
            ).bind(record.id).fetch_optional(&mut **self.transaction).await
                .map_err(|error| Rejection::Storage("read current activation receipt", error))?
        } else {
            None
        };
        if bundle.parsed.contains_only_native_providers() {
            let profiles = provider_projection::qualify(&bundle, validate_providers)
                .map_err(|why| Rejection::Activation("prepare LLM provider registry", why))?;
            provider_projection::check_conflicts(
                self.connection(),
                policy,
                revocations,
                code,
                &profiles,
                validate_providers,
            )
            .await?;
            return Ok(if current.as_deref() == Some("activated") {
                Decision::Effective
            } else {
                Decision::Promote
            });
        }
        if bundle.parsed.contains_only_data_templates() {
            // ZIP verification already checked every declared JSON member. No
            // runtime or external registry owns these downloadable bytes.
            return Ok(if current.as_deref() == Some("activated") {
                Decision::Effective
            } else {
                Decision::Promote
            });
        }
        if bundle.parsed.is_wasm_preview_family() {
            let presets = if bundle.parsed.is_mixed_wasm_preview_family() {
                service_projection::presets(&bundle.parsed, &bundle.presets, policy.version())
                    .map_err(|why| Rejection::Activation("prepare signed Service presets", why))?
            } else {
                Vec::new()
            };
            if current.as_deref() == Some("activated") {
                return Ok(Decision::Effective);
            }
            preview_projection::check_conflicts(self.connection(), code, &bundle.parsed).await?;
            if !presets.is_empty() {
                service_projection::check_conflicts(
                    self.connection(),
                    code,
                    policy.version(),
                    &presets,
                )
                .await?;
            }
            return Ok(Decision::Promote);
        }
        if bundle.parsed.contains_http_file_protocols() {
            let (definitions, presets) =
                file_projection::qualify(&bundle, policy.version(), validate_files)
                    .map_err(|why| Rejection::Activation("prepare File Sharing registry", why))?;
            if current.as_deref() == Some("activated") {
                return Ok(Decision::Effective);
            }
            file_projection::check_conflicts(
                self.connection(),
                code,
                policy.version(),
                &definitions,
                &presets,
            )
            .await?;
            return Ok(Decision::Promote);
        }
        if !bundle.parsed.contains_only_wasm_documents() {
            // Declarative Services neither run a guest nor create accounts or records.
            let presets =
                service_projection::presets(&bundle.parsed, &bundle.presets, policy.version())
                    .map_err(|_| Rejection::Conflict("unsupported_runtime"))?;
            if current.as_deref() == Some("activated") {
                return Ok(Decision::Effective);
            }
            service_projection::check_conflicts(
                self.connection(),
                code,
                policy.version(),
                &presets,
            )
            .await?;
            return Ok(Decision::Promote);
        }

        let occupied: Vec<String> = query_scalar(
            "SELECT manifest FROM public.plugin_releases
             WHERE code <> $1 AND active AND installed AND NOT revoked ORDER BY code",
        )
        .bind(code)
        .fetch_all(&mut **self.transaction)
        .await
        .map_err(|error| Rejection::Storage("read existing format ownership", error))?;
        let occupied = occupied
            .into_iter()
            .map(|manifest| {
                serde_json::from_str::<Manifest>(&manifest)
                    .map(|manifest| {
                        manifest
                            .document_codes()
                            .map(str::to_owned)
                            .collect::<Vec<_>>()
                    })
                    .map_err(|_| Rejection::Internal("decode selected plugin manifest"))
            })
            .collect::<Result<Vec<_>, _>>()?
            .into_iter()
            .flatten()
            .collect::<Vec<_>>();
        let codes = bundle
            .parsed
            .document_codes()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        validate_formats(&codes, &occupied)
            .map_err(|reason| Rejection::Activation("prepare Document registry", reason))?;
        if current.as_deref() == Some("activated") {
            return Ok(Decision::Effective);
        }
        chromium
            .qualify(modules(&bundle, &codes)?)
            .await
            .map_err(|reason| Rejection::Activation("qualify signed browser modules", reason))?;
        Ok(Decision::Promote)
    }
}

impl Prepared<'_, '_> {
    pub fn connection(&mut self) -> &mut PgConnection {
        self.locked.connection()
    }

    /// Outer failure rolls back the transaction. An inner qualification failure
    /// commits only the activation_error receipt and must not change selection.
    pub async fn finish_activation(
        self,
        user_id: i32,
        revocations: &CatalogueRevocations,
    ) -> Result<Result<Installed, Rejection>, Rejection> {
        let Self {
            locked,
            admission,
            preview,
            forced,
            decision,
            code,
            version,
            host_revision,
        } = self;
        if revocations.revoked(preview.digest.clone()).await? {
            return Err(Rejection::Conflict("revoked"));
        }
        let actor = Actor {
            user_id: Some(user_id),
            host_version: preview.host_version.clone(),
            host_identity: preview.host_identity.clone(),
            host_revision,
        };
        match decision {
            Decision::Effective => (),
            Decision::Promote => {
                registry::store_change(
                    locked.transaction,
                    &actor,
                    &code,
                    &version,
                    Action::Activate,
                    admission,
                    Confirmation::Apply { forced },
                )
                .await
                .map_err(|error| storage("commit activation selection and receipt", error))?;
            }
            Decision::Failed(failure) => {
                record_operation_failure("activate", &failure, None, file!(), line!()).await;
                registry::store_change(
                    locked.transaction,
                    &actor,
                    &code,
                    &version,
                    Action::Activate,
                    admission,
                    Confirmation::ActivationError,
                )
                .await
                .map_err(|error| storage("store activation failure receipt", error))?;
                return Ok(Err(failure));
            }
        }
        Ok(Ok(Installed {
            preview,
            installed: true,
            selected: true,
            active: true,
            forced,
        }))
    }
}

fn modules(bundle: &VerifiedArchive, codes: &[String]) -> Result<Vec<Vec<u8>>, Rejection> {
    codes
        .iter()
        .map(|code| {
            bundle
                .member(&format!("frontend/{code}.mjs"))
                .map(<[u8]>::to_vec)
                .ok_or(Rejection::Activation(
                    "verify archive",
                    "signed browser module missing",
                ))
        })
        .collect()
}
