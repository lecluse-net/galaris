//! Effective Service presets are projected from the existing signed release registry.

use std::collections::BTreeSet;

use galaris_database::{Error, PgConnection, Row, query, query_scalar};
use galaris_services::rest_catalogue::{Preset, ServiceDraft, local_catalogue};
use serde_json::Value;

use crate::{
    admin::{CatalogueRevocations, Rejection},
    bundles::{MAX_UPLOAD_BYTES, VerifiedArchive},
    document_projection::HostPolicy,
    manifest::Manifest,
    registry_read::{StoredArchive, selected_executables, verified_archive},
};

pub(super) fn presets(
    manifest: &Manifest,
    values: &[Value],
    host: &str,
) -> Result<Vec<Preset>, &'static str> {
    let mixed = manifest.is_mixed_wasm_preview_family();
    if !(manifest.contains_only_service_presets() || mixed) || values.is_empty() {
        return Err("Not a supported signed declarative Service release");
    }
    // The mixed family must use the native copy route that binds signed
    // provenance under the registry lock. Its first qualified sheet is HTTP MCP.
    if mixed
        && values.iter().any(|value| {
            value["mcp_config"]["type"].as_str() != Some("http")
        })
    {
        return Err("Mixed release requires Streamable HTTP MCP Service presets");
    }
    let entries = values
        .iter()
        .map(|value| Preset::signed_declarative(value, host))
        .collect::<Result<Vec<_>, _>>()?;
    let declared: BTreeSet<_> = manifest.preset_codes().collect();
    let supplied: BTreeSet<_> = entries.iter().map(Preset::code).collect();
    if declared != supplied || entries.len() != declared.len() {
        return Err("Service presets differ from their signed declarations");
    }
    Ok(entries)
}

pub(super) fn supports(archive: &VerifiedArchive, policy: &HostPolicy) -> bool {
    presets(&archive.parsed, &archive.presets, policy.version()).is_ok()
}

pub struct Selection {
    pub digest: String,
    pub entries: Vec<Preset>,
}

/// Bind an ordinary editable copy under the caller's installation lock and
/// return the exact signed digest for the commit-time revocation check.
pub async fn bind_selected(
    connection: &mut PgConnection,
    policy: &HostPolicy,
    revocations: &CatalogueRevocations,
    draft: &mut ServiceDraft,
) -> Result<String, Rejection> {
    let active = read(connection, policy, revocations, None)
        .await
        .map_err(|error| Rejection::Storage("read signed Service preset provenance", error))?;
    for selection in active {
        if draft.bind_declarative_preset(&selection.entries).is_ok() {
            return Ok(selection.digest);
        }
    }
    Err(Rejection::Conflict("inactive_service_preset"))
}

pub async fn read(
    connection: &mut PgConnection,
    policy: &HostPolicy,
    revocations: &CatalogueRevocations,
    digest: Option<&str>,
) -> Result<Vec<Selection>, Error> {
    let mut selected = read_standalone_presets(connection, policy, revocations, digest).await?;
    let host = policy.version().to_owned();
    // Unlike a Service-only archive, the sheet cannot be used independently
    // of its executable release's trust and activation receipt.
    selected.extend(
        selected_executables(
            connection,
            policy,
            revocations,
            digest,
            Manifest::is_mixed_wasm_preview_family,
            move |bundle| {
                // Recheck the signed shape, not just the stored selection metadata.
                if !bundle.parsed.is_mixed_wasm_preview_family() {
                    return None;
                }
                Some(Selection {
                    digest: bundle.digest.clone(),
                    entries: presets(&bundle.parsed, &bundle.presets, &host).ok()?,
                })
            },
        )
        .await?,
    );
    Ok(selected)
}

async fn read_standalone_presets(
    connection: &mut PgConnection,
    policy: &HostPolicy,
    revocations: &CatalogueRevocations,
    digest: Option<&str>,
) -> Result<Vec<Selection>, Error> {
    if policy.publishers.is_empty() {
        return Ok(Vec::new());
    }
    let metadata = query(
        "SELECT id, manifest, digest, forced_host FROM public.plugin_releases AS release
         WHERE active AND installed AND NOT revoked AND split_part(code, '.', 1) = ANY($1)
           AND ($2::TEXT IS NULL OR digest = $2)
           AND 'activated' = (
               SELECT event.operation FROM public.plugin_events AS event
               WHERE event.release_id = release.id AND event.operation <> 'activation_error'
               ORDER BY event.id DESC LIMIT 1
           )
         ORDER BY code",
    )
    .bind(policy.publishers.keys().cloned().collect::<Vec<_>>())
    .bind(digest)
    .try_map(|row| {
        Ok((
            row.try_get::<i32, _>("id")?,
            row.try_get::<String, _>("manifest")?,
            row.try_get::<String, _>("digest")?,
            row.try_get::<Option<String>, _>("forced_host")?,
        ))
    })
    .fetch_all(&mut *connection)
    .await?;
    let rows = metadata
        .into_iter()
        .filter(|(_, manifest, _, forced)| {
            serde_json::from_str::<Manifest>(manifest).is_ok_and(|manifest| {
                manifest.contains_only_service_presets()
                    && (manifest.host_supported(policy.version())
                        || forced.is_some() && forced.as_deref() == policy.forced_host.as_deref())
            })
        })
        .collect::<Vec<_>>();
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let Ok(revoked) = revocations.cached().await else {
        // Never expose a selected preset against an unreadable trust watermark.
        return Ok(Vec::new());
    };
    let mut selected = Vec::new();
    for (id, _, digest, _) in rows {
        if revoked.contains(&digest) {
            continue;
        }
        let stored = query(
            "SELECT archive, code, version, signer, manifest FROM public.plugin_releases
             WHERE id = $1 AND octet_length(archive) <= $2",
        )
        .bind(id)
        .bind(MAX_UPLOAD_BYTES as i32)
        .try_map(|row| {
            Ok(StoredArchive {
                bytes: row.try_get("archive")?,
                code: row.try_get("code")?,
                version: row.try_get("version")?,
                signer: row.try_get("signer")?,
                manifest: row.try_get("manifest")?,
            })
        })
        .fetch_optional(&mut *connection)
        .await?;
        let Some(stored) = stored else {
            continue;
        };
        let policy = policy.clone();
        let entry = tokio::task::spawn_blocking(move || {
            let bundle = verified_archive(&stored, &digest, &policy.publishers).ok()?;
            let entries = presets(&bundle.parsed, &bundle.presets, policy.version()).ok()?;
            Some(Selection { digest, entries })
        })
        .await
        .map_err(|_| Error::Protocol("Service preset preparation did not complete".to_owned()))?;
        selected.extend(entry);
    }
    Ok(selected)
}

pub(super) async fn check_conflicts(
    connection: &mut PgConnection,
    code: &str,
    host: &str,
    entries: &[Preset],
) -> Result<(), Rejection> {
    let desired: BTreeSet<_> = entries.iter().map(Preset::code).collect();
    let host = host.to_owned();
    let base = tokio::task::spawn_blocking(move || local_catalogue(&host))
        .await
        .map_err(|_| Rejection::Internal("Service catalogue preparation did not complete"))?
        .map_err(Rejection::Internal)?;
    if base.codes().any(|code| desired.contains(code)) {
        return Err(Rejection::Conflict("preset_conflict"));
    }
    let occupied: Vec<String> = query_scalar(
        "SELECT manifest FROM public.plugin_releases
         WHERE code <> $1 AND active AND installed AND NOT revoked ORDER BY code",
    )
    .bind(code)
    .fetch_all(connection)
    .await
    .map_err(|error| Rejection::Storage("read existing preset ownership", error))?;
    for manifest in occupied {
        let manifest: Manifest = serde_json::from_str(&manifest)
            .map_err(|_| Rejection::Internal("decode selected plugin manifest"))?;
        if manifest.preset_codes().any(|code| desired.contains(code)) {
            return Err(Rejection::Conflict("preset_conflict"));
        }
    }
    Ok(())
}
