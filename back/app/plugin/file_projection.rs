//! Effective signed HTTP-file definitions admitted by the existing plugin registry.

use std::collections::{BTreeMap, BTreeSet};

use galaris_database::{Error, PgConnection, query_scalar};
use galaris_services::rest_catalogue::Preset;

use crate::{
    admin::{CatalogueRevocations, Rejection},
    bundles::VerifiedArchive,
    document_projection::HostPolicy,
    manifest::Manifest,
    registry_read::selected_executables,
    service_projection,
};

pub type Validate = fn(&str) -> Result<(), &'static str>;

pub struct Selection {
    pub digest: String,
    pub protocols: BTreeMap<String, String>,
    pub entries: Vec<Preset>,
}

pub(super) fn qualify(
    bundle: &VerifiedArchive,
    host: &str,
    validate: Validate,
) -> Result<(BTreeMap<String, String>, Vec<Preset>), &'static str> {
    if !bundle.parsed.contains_http_file_protocols() {
        return Err("Not a native HTTP file provider bundle");
    }
    let names = bundle.parsed.file_protocol_codes().collect::<BTreeSet<_>>();
    let definitions = names
        .iter()
        .map(|name| {
            let bytes = bundle
                .member(&format!("backend/{name}.json"))
                .ok_or("Missing signed file provider definition")?;
            let source =
                std::str::from_utf8(bytes).map_err(|_| "File provider definition must be UTF-8")?;
            validate(source)?;
            Ok(((*name).to_owned(), source.to_owned()))
        })
        .collect::<Result<_, &'static str>>()?;
    let presets = bundle
        .presets
        .iter()
        .map(|value| Preset::signed_http_file(value, host, &names))
        .collect::<Result<Vec<_>, _>>()?;
    Ok((definitions, presets))
}

pub(super) async fn check_conflicts(
    db: &mut PgConnection,
    plugin: &str,
    host: &str,
    definitions: &BTreeMap<String, String>,
    presets: &[Preset],
) -> Result<(), Rejection> {
    if !presets.is_empty() {
        service_projection::check_conflicts(db, plugin, host, presets).await?;
    }
    let existing: Vec<String> = query_scalar(
        "SELECT manifest FROM public.plugin_releases
         WHERE code <> $1 AND active AND installed AND NOT revoked ORDER BY code",
    )
    .bind(plugin)
    .fetch_all(db)
    .await
    .map_err(|error| Rejection::Storage("read existing file-provider ownership", error))?;
    for raw in existing {
        let manifest: Manifest = serde_json::from_str(&raw)
            .map_err(|_| Rejection::Internal("decode selected plugin manifest"))?;
        if manifest
            .file_protocol_codes()
            .any(|name| definitions.contains_key(name))
        {
            return Err(Rejection::Activation(
                "prepare File Sharing registry",
                "A file provider code is already selected",
            ));
        }
    }
    Ok(())
}

pub async fn read(
    db: &mut PgConnection,
    policy: &HostPolicy,
    revocations: &CatalogueRevocations,
    digest: Option<&str>,
    provider: Option<&str>,
    validate: Validate,
) -> Result<Vec<Selection>, Error> {
    // Presets want the live host version. Move only that verified policy scalar
    // into the archive worker, never any configured connection.
    let version = policy.host_version.clone();
    selected_executables(
        db,
        policy,
        revocations,
        digest,
        |manifest| {
            manifest.contains_http_file_protocols()
                && provider.is_none_or(|provider| {
                    manifest.file_protocol_codes().any(|code| code == provider)
                })
        },
        move |bundle| {
            let (protocols, entries) = qualify(bundle, &version, validate).ok()?;
            Some(Selection {
                digest: bundle.digest.clone(),
                protocols,
                entries,
            })
        },
    )
    .await
}
