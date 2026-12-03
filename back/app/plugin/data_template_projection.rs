//! Read downloadable JSON from the effective signed Plugin release, without a runtime.

use galaris_database::{Error, PgConnection, PgPool, Row, query, query_scalar};

use crate::{
    VerificationError,
    admin::{CatalogueRevocations, Rejection},
    bundles::{MAX_UPLOAD_BYTES, VerifiedArchive, verify_bytes},
    document_projection::HostPolicy,
    manifest::{Manifest, canonical_manifest},
    public_key, service_projection, sha256,
};

// Match the other standalone publication ports' durable activation receipt.
// An activation error cannot displace the last successful selection event.
const EFFECTIVE: &str = "release.active AND release.installed AND NOT release.revoked
    AND 'activated' = (
        SELECT event.operation FROM public.plugin_events AS event
        WHERE event.release_id=release.id AND event.operation <> 'activation_error'
        ORDER BY event.id DESC LIMIT 1
    )";

struct Selection {
    id: i32,
    row_version: String,
    digest: String,
    signer: String,
    code: String,
    version: String,
    manifest: Manifest,
}

async fn eligible(
    db: &mut PgConnection,
    policy: &HostPolicy,
    code: Option<&str>,
) -> Result<Vec<Selection>, Error> {
    if policy.publishers.is_empty() {
        return Ok(Vec::new());
    }
    let rows = query(&format!(
        "SELECT release.id, release.xmin::text AS row_version, release.digest,
                 release.signer, release.code, release.version, release.manifest, release.forced_host
         FROM public.plugin_releases AS release
         WHERE {EFFECTIVE} AND ($1::text IS NULL OR release.code=$1)
           AND split_part(release.code, '.', 1)=ANY($2) ORDER BY release.code",
    ))
    .bind(code)
    .bind(policy.publishers.keys().cloned().collect::<Vec<_>>())
    .fetch_all(&mut *db)
    .await?;
    let mut selected = Vec::new();
    for row in rows {
        let code = row.try_get::<String, _>("code")?;
        let version = row.try_get::<String, _>("version")?;
        let signer = row.try_get::<String, _>("signer")?;
        let forced_host = row.try_get::<Option<&str>, _>("forced_host")?;
        let Ok(manifest) = serde_json::from_str::<Manifest>(row.try_get("manifest")?) else {
            continue;
        };
        let prefix = code
            .split_once('.')
            .map(|(publisher, _)| publisher)
            .unwrap_or_default();
        // A template in an executable release must not outlive the release's
        // right to execute. The active receipt covers the entire signed archive.
        let admits_models = manifest.contains_only_data_templates()
            || (manifest.is_wasm_preview_family()
                && manifest.template_codes().next().is_some()
                && policy.executable.contains(prefix));
        if !admits_models
            || manifest.identity() != (code.as_str(), version.as_str())
            || !(manifest.host_supported(policy.version())
                || forced_host.is_some() && forced_host == policy.forced_host.as_deref())
            || !policy
                .publishers
                .get(prefix)
                .and_then(|key| public_key(key))
                .is_some_and(|key| sha256(&key) == signer)
        {
            continue;
        }
        selected.push(Selection {
            id: row.try_get("id")?,
            row_version: row.try_get("row_version")?,
            digest: row.try_get("digest")?,
            signer,
            code,
            version,
            manifest,
        });
    }
    Ok(selected)
}

impl Selection {
    async fn archive(&self, db: &mut PgConnection) -> Result<Option<Vec<u8>>, Error> {
        query_scalar(&format!(
            "SELECT release.archive FROM public.plugin_releases AS release
             WHERE {EFFECTIVE} AND release.id=$1 AND release.digest=$2 AND release.xmin::text=$3
               AND octet_length(release.archive) <= $4",
        ))
        .bind(self.id)
        .bind(&self.digest)
        .bind(&self.row_version)
        .bind(MAX_UPLOAD_BYTES as i32)
        .fetch_optional(db)
        .await
    }

    fn verify(&self, archive: &[u8], policy: &HostPolicy) -> Result<VerifiedArchive, Rejection> {
        let verified = verify_bytes(archive, &policy.publishers).map_err(|error| match error {
            VerificationError::ArchiveTooLarge => Rejection::Invalid("archive_too_large"),
            other => Rejection::from(other),
        })?;
        if verified.digest != self.digest
            || verified.signer != self.signer
            || verified.parsed.identity() != (self.code.as_str(), self.version.as_str())
            || canonical_manifest(&verified.parsed).map_err(Rejection::Internal)?
                != canonical_manifest(&self.manifest).map_err(Rejection::Internal)?
        {
            return Err(Rejection::Conflict("invalid_bundle"));
        }
        if verified.parsed.is_mixed_wasm_preview_family()
            && !service_projection::supports(&verified, policy)
        {
            return Err(Rejection::Conflict("not_found"));
        }
        Ok(verified)
    }
}

/// Used by Plugin inventory and detail to show the download action only for
/// releases whose stored archive still verifies against the selected receipt.
pub async fn effective_archives(
    connection: &mut PgConnection,
    policy: &HostPolicy,
    revocations: &CatalogueRevocations,
) -> Result<Vec<String>, Error> {
    let selected = eligible(connection, policy, None).await?;
    if selected.is_empty() {
        return Ok(Vec::new());
    }
    let Ok(revoked) = revocations.cached().await else {
        return Ok(Vec::new());
    };
    let mut effective = Vec::new();
    for candidate in selected {
        if revoked.contains(&candidate.digest) {
            continue;
        }
        if let Some(archive) = candidate.archive(connection).await? {
            let policy = policy.clone();
            let usable = tokio::task::spawn_blocking(move || {
                candidate
                    .verify(&archive, &policy)
                    .ok()
                    .map(|_| candidate.digest)
            })
            .await
            .map_err(|_| {
                Error::Protocol("Data template preparation did not complete".to_owned())
            })?;
            effective.extend(usable);
        }
    }
    Ok(effective)
}

pub struct Download {
    selection: Selection,
    bytes: Vec<u8>,
}

impl Download {
    /// Run on the caller's fresh authorization snapshot after ZIP verification.
    pub async fn still_selected(
        &self,
        connection: &mut PgConnection,
        revocations: &CatalogueRevocations,
    ) -> Result<bool, Error> {
        if !revocations
            .cached()
            .await
            .is_ok_and(|set| !set.contains(&self.selection.digest))
        {
            return Ok(false);
        }
        query_scalar(&format!(
            "SELECT EXISTS(SELECT 1 FROM public.plugin_releases AS release
             WHERE {EFFECTIVE} AND release.id=$1 AND release.digest=$2 AND release.xmin::text=$3)",
        ))
        .bind(self.selection.id)
        .bind(&self.selection.digest)
        .bind(&self.selection.row_version)
        .fetch_one(connection)
        .await
    }

    pub fn into_bytes(self) -> Vec<u8> {
        self.bytes
    }
}

pub async fn prepare_download(
    pool: &PgPool,
    policy: &HostPolicy,
    revocations: &CatalogueRevocations,
    code: &str,
    template: &str,
) -> Result<Download, Rejection> {
    let not_found = || Rejection::Conflict("not_found");
    let Some(selection) = ({
        let mut connection = pool
            .acquire()
            .await
            .map_err(|error| Rejection::Storage("open Data template read", error))?;
        eligible(&mut connection, policy, Some(code))
            .await
            .map_err(|error| Rejection::Storage("read Data template selection", error))?
            .into_iter()
            .next()
    }) else {
        return Err(not_found());
    };
    if !selection
        .manifest
        .template_codes()
        .any(|declared| declared == template)
        || !revocations
            .cached()
            .await
            .is_ok_and(|set| !set.contains(&selection.digest))
    {
        return Err(not_found());
    }
    let archive = {
        let mut connection = pool
            .acquire()
            .await
            .map_err(|error| Rejection::Storage("open Data template archive", error))?;
        selection
            .archive(&mut connection)
            .await
            .map_err(|error| Rejection::Storage("read Data template archive", error))?
            .ok_or_else(not_found)?
    };
    let policy = policy.clone();
    let path = format!("data/{template}.json");
    tokio::task::spawn_blocking(move || {
        let archive = selection.verify(&archive, &policy)?;
        let bytes = archive
            .member(&path)
            .ok_or(Rejection::Conflict("invalid_bundle"))?
            .to_vec();
        Ok(Download { selection, bytes })
    })
    .await
    .map_err(|_| Rejection::Internal("Data template verification did not complete"))?
}
