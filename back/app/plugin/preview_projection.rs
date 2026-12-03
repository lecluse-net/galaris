//! Effective signed preview converters use the existing registry and Wasmi ABI.

use galaris_database::{Error, PgConnection, query_scalar};

use crate::{
    admin::{CatalogueRevocations, Rejection},
    document_projection::HostPolicy,
    manifest::{Manifest, WasmContribution},
    registry_read::selected_executables,
    service_projection, wasm_preview,
};

#[derive(Clone)]
pub struct Preview {
    pub code: String,
    pub digest: String,
    pub max_input_bytes: usize,
    max_output_bytes: usize,
    module: Vec<u8>,
}

impl Preview {
    pub fn convert(&self, source: &[u8]) -> Result<String, &'static str> {
        if source.len() > self.max_input_bytes {
            return Err("Preview input exceeds the plugin's declared size");
        }
        wasm_preview::convert(&self.module, source, self.max_output_bytes)
    }
}

pub async fn read(
    db: &mut PgConnection,
    policy: &HostPolicy,
    revocations: &CatalogueRevocations,
    digest: Option<&str>,
    filename: Option<&str>,
) -> Result<Vec<Preview>, Error> {
    let filename = filename.map(str::to_lowercase);
    let matching = filename.clone();
    let execution_policy = policy.clone();
    let groups = selected_executables(
        db,
        policy,
        revocations,
        digest,
        move |manifest| {
            manifest.is_wasm_preview_family()
                && matching.as_ref().is_none_or(|filename| {
                    manifest.wasm_contributions().any(|entry| {
                        matches!(entry, WasmContribution::Preview { source_extension, .. }
                        if filename.ends_with(source_extension))
                    })
                })
        },
        move |bundle| {
            if bundle.parsed.is_mixed_wasm_preview_family()
                && !service_projection::supports(bundle, &execution_policy)
            {
                return None;
            }
            let entries = bundle
                .parsed
                .wasm_contributions()
                .filter_map(|entry| {
                    let WasmContribution::Preview {
                        code,
                        source_extension,
                        max_input_bytes,
                        max_output_bytes,
                    } = entry
                    else {
                        return None;
                    };
                    if filename
                        .as_ref()
                        .is_some_and(|filename| !filename.ends_with(source_extension))
                    {
                        return None;
                    }
                    let module = bundle.member(&format!("backend/{code}.wasm"))?;
                    Some(Preview {
                        code: code.to_owned(),
                        digest: bundle.digest.clone(),
                        max_input_bytes,
                        max_output_bytes,
                        module: module.to_vec(),
                    })
                })
                .collect::<Vec<_>>();
            Some(entries)
        },
    )
    .await?;
    let mut entries = groups.into_iter().flatten().collect::<Vec<_>>();
    // Same priority (zero) and lexical tie-breaking as the legacy registrar.
    entries.sort_by(|left, right| left.code.cmp(&right.code));
    Ok(entries)
}

pub(super) async fn check_conflicts(
    db: &mut PgConnection,
    plugin: &str,
    candidate: &Manifest,
) -> Result<(), Rejection> {
    let existing: Vec<String> = query_scalar(
        "SELECT manifest FROM public.plugin_releases
         WHERE code <> $1 AND active AND installed AND NOT revoked ORDER BY code",
    )
    .bind(plugin)
    .fetch_all(db)
    .await
    .map_err(|error| Rejection::Storage("read existing preview converter ownership", error))?;
    let proposed = candidate
        .preview_codes()
        .collect::<std::collections::BTreeSet<_>>();
    for raw in existing {
        let manifest: Manifest = serde_json::from_str(&raw)
            .map_err(|_| Rejection::Internal("decode selected plugin manifest"))?;
        if manifest.preview_codes().any(|name| proposed.contains(name)) {
            return Err(Rejection::Activation(
                "prepare preview registry",
                "A preview converter code is already selected",
            ));
        }
    }
    Ok(())
}
