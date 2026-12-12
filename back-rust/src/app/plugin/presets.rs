//! Signed service presets use the same schema and compatibility checks as the
//! built-in service catalogue. Never execute a plugin to enumerate definitions.

use serde_json::Value;
use sqlx::{PgConnection, PgPool};

use super::{
    provider::{ProviderPolicy, RELEASE_FIELDS, StoredMetadata},
    registry::Error,
};
use crate::app::services;

pub(super) fn parse(
    data: &[u8],
    code: &str,
    plugin: &str,
    version: &str,
    extra_protocols: &[String],
) -> Option<(Value, bool)> {
    if data.len() > 512 * 1024 {
        return None;
    }
    let options = serde_saphyr::options! {
        budget: serde_saphyr::budget! {
            max_documents: 1, max_events: 4096, max_depth: 16, max_aliases: 0,
        },
    };
    let mut definition: Value =
        serde_saphyr::from_str_with_options(std::str::from_utf8(data).ok()?, options).ok()?;
    if definition["code"] != code {
        return None;
    }
    let metadata = definition.get_mut("catalog")?.as_object_mut()?;
    for (key, value) in [("plugin_code", plugin), ("plugin_version", version)] {
        if metadata
            .get(key)
            .is_some_and(|existing| !existing.is_null() && existing != "")
        {
            return None;
        }
        metadata.insert(key.into(), Value::String(value.to_owned()));
    }
    let mut entry = services::catalogue_preset(definition, extra_protocols).ok()?;
    Some((entry["definition"].take(), entry["compatible"].as_bool()?))
}

#[derive(Default)]
pub(crate) struct ActiveContributions {
    pub(crate) presets: Vec<Value>,
    pub(crate) file_protocols: Vec<(String, String)>,
}

pub(crate) async fn active_contributions(
    pool: &PgPool,
) -> Result<ActiveContributions, sqlx::Error> {
    let policy = ProviderPolicy::from_env().map_err(|error| sqlx::Error::Protocol(error.into()))?;
    let policy = super::registry::live_policy(policy.clone());
    let mut db = pool.acquire().await?;
    selected(&mut db, &policy).await
}

pub(crate) async fn active_file_protocols(
    pool: &PgPool,
) -> Result<Vec<(String, String)>, sqlx::Error> {
    Ok(active_contributions(pool).await?.file_protocols)
}

async fn selected(
    db: &mut PgConnection,
    policy: &ProviderPolicy,
) -> Result<ActiveContributions, sqlx::Error> {
    let rows: Vec<StoredMetadata> = sqlx::query_as(&format!(
        "SELECT {RELEASE_FIELDS} FROM public.plugin_releases
         WHERE active AND installed AND NOT revoked ORDER BY code"
    ))
    .fetch_all(&mut *db)
    .await?;
    let index = policy.watermark().await?;
    let mut contributions = ActiveContributions::default();
    for row in rows {
        let Some(manifest) = row.manifest() else {
            continue;
        };
        if !manifest.declarative()
            && (!policy.allowed(&row.code) || !super::registry::published(policy, &row.digest))
            || index
                .as_ref()
                .is_some_and(|index| index.is_revoked(&row.digest))
            || !manifest.host_supported(&policy.host_version)
                && !policy.forced(row.forced_host.as_deref())
        {
            continue;
        }
        if let Some(bundle) = row.verify(db, policy, true).await?
            && bundle.presets_supported
        {
            contributions.file_protocols.extend(
                bundle
                    .manifest
                    .file_protocol_labels()
                    .map(|(code, label)| (code.to_owned(), label.to_owned())),
            );
            contributions.presets.extend(bundle.presets);
        }
    }
    if policy.is_dev {
        let disabled: Vec<String> = sqlx::query_scalar(
            "SELECT code FROM public.plugin_development_samples WHERE NOT active
             UNION SELECT code FROM public.plugin_releases WHERE code IN ('sample.mcp','sample.rest')"
        ).fetch_all(&mut *db).await?;
        let samples = super::samples::presets(policy).await;
        contributions
            .presets
            .extend(samples.into_iter().filter(|sample| {
                !disabled
                    .iter()
                    .any(|code| sample["catalog"]["plugin_code"].as_str() == Some(code.as_str()))
            }));
    }
    Ok(contributions)
}

pub(super) async fn check_conflicts(
    db: &mut PgConnection,
    policy: &ProviderPolicy,
    owner: &str,
    presets: &[Value],
) -> Result<(), Error> {
    if presets.is_empty() {
        return Ok(());
    }
    let base = services::base_preset_codes()
        .await
        .map_err(|_| Error::Conflict("catalog_unavailable"))?;
    let active = selected(db, policy).await?.presets;
    if presets.iter().any(|preset| {
        base.iter()
            .any(|code| preset["code"].as_str() == Some(code.as_str()))
            || active.iter().any(|other| {
                other["catalog"]["plugin_code"] != owner && other["code"] == preset["code"]
            })
    }) {
        return Err(Error::Conflict("preset_conflict"));
    }
    Ok(())
}
