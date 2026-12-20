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
    pub(crate) documents: Vec<super::DocumentFormat>,
    pub(crate) previews: std::collections::BTreeMap<String, String>,
    pub(crate) files: std::collections::BTreeMap<String, Vec<String>>,
    pub(crate) file_protocols: Vec<(String, String)>,
}

pub(crate) async fn active_contributions(
    pool: &PgPool,
) -> Result<ActiveContributions, sqlx::Error> {
    let policy = ProviderPolicy::from_env().map_err(|error| sqlx::Error::Protocol(error.into()))?;
    let mut db = pool.acquire().await?;
    selected(&mut db, policy, Selection::Services).await
}

pub(crate) async fn active_file_protocols(
    pool: &PgPool,
) -> Result<Vec<(String, String)>, sqlx::Error> {
    let policy = ProviderPolicy::from_env().map_err(|error| sqlx::Error::Protocol(error.into()))?;
    let mut db = pool.acquire().await?;
    Ok(selected(&mut db, policy, Selection::Files)
        .await?
        .file_protocols)
}

pub(crate) async fn preview_matches(pool: &PgPool, name: &str) -> Result<bool, sqlx::Error> {
    let policy = ProviderPolicy::from_env().map_err(|error| sqlx::Error::Protocol(error.into()))?;
    let mut db = pool.acquire().await?;
    let rules = selected(&mut db, policy, Selection::Previews)
        .await?
        .previews;
    Ok(rules.keys().any(|extension| name.ends_with(extension)))
}

#[derive(Clone, Copy)]
enum Selection {
    Services,
    Documents,
    Previews,
    Files,
}

async fn selected(
    db: &mut PgConnection,
    policy: &ProviderPolicy,
    selection: Selection,
) -> Result<ActiveContributions, sqlx::Error> {
    use super::manifest::Member;
    let rows: Vec<StoredMetadata> = sqlx::query_as(&format!(
        "SELECT {RELEASE_FIELDS} FROM public.plugin_releases
         WHERE active AND installed AND NOT revoked ORDER BY code"
    ))
    .fetch_all(&mut *db)
    .await?;
    let index = if rows.is_empty() {
        None
    } else {
        policy.watermark().await?
    };
    let candidates: Vec<_> = rows
        .iter()
        .filter(|row| {
            row.manifest().is_some_and(|manifest| {
                manifest.members().any(|member| match selection {
                    Selection::Services => matches!(member, Member::Preset(..) | Member::Files(..)),
                    Selection::Documents => matches!(member, Member::Document(..)),
                    Selection::Previews => matches!(member, Member::Preview(..)),
                    Selection::Files => matches!(member, Member::Files(..)),
                }) && (manifest.declarative() || policy.allowed(&row.code))
                    && !index
                        .as_ref()
                        .is_some_and(|index| index.is_revoked(&row.digest))
                    && (manifest.host_supported(&policy.host_version)
                        || policy.forced(row.forced_host.as_deref()))
            })
        })
        .collect();
    let mut contributions = ActiveContributions::default();
    StoredMetadata::verify_selected(db, policy, true, &candidates, |_, bundle| {
        if bundle.presets_supported {
            contributions.file_protocols.extend(
                bundle
                    .manifest
                    .file_protocol_labels()
                    .map(|(code, label)| (code.to_owned(), label.to_owned())),
            );
            contributions.previews.extend(bundle.previews);
            contributions.files.extend(bundle.files);
            contributions.documents.extend(bundle.documents);
            contributions.presets.extend(bundle.presets);
        }
    })
    .await?;
    if policy.is_dev && matches!(selection, Selection::Services) {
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

/// Called under the registry writer lock, before withdrawing the previous release.
pub(super) async fn check_extensions(
    db: &mut PgConnection,
    policy: &ProviderPolicy,
    candidate: &super::archive::VerifiedArchive,
) -> Result<(), Error> {
    if candidate.documents.is_empty() && candidate.files.is_empty() && candidate.previews.is_empty()
    {
        return Ok(());
    }
    let rows: Vec<StoredMetadata> = sqlx::query_as(&format!(
        "SELECT {RELEASE_FIELDS} FROM public.plugin_releases
         WHERE active AND installed AND NOT revoked AND code<>$1"
    ))
    .bind(&candidate.manifest.code)
    .fetch_all(&mut *db)
    .await?;
    let mut conflict = false;
    StoredMetadata::verify_selected(
        db,
        policy,
        true,
        &rows.iter().collect::<Vec<_>>(),
        |_, other| {
            conflict |= other
                .documents
                .iter()
                .any(|a| candidate.documents.iter().any(|b| a.code == b.code))
                || other
                    .files
                    .keys()
                    .any(|code| candidate.files.contains_key(code))
                || other
                    .previews
                    .keys()
                    .any(|suffix| candidate.previews.contains_key(suffix));
        },
    )
    .await?;
    if conflict {
        return Err(Error::Conflict("activation_error"));
    }
    Ok(())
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
    let active = selected(db, policy, Selection::Services).await?.presets;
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

#[derive(Debug)]
pub(crate) struct DocumentFormat {
    pub code: String,
    pub version: i32,
    pub editor: Option<Value>,
}

impl DocumentFormat {
    pub(super) fn parse(
        code: &str,
        version: u32,
        label: &super::manifest::Labels,
        digest: &str,
        data: &[u8],
    ) -> Option<Self> {
        let config: Value = serde_json::from_slice(data).ok()?;
        if config != serde_json::json!({"codec":"png"}) || code == "sample.drawing" {
            return None;
        }
        Some(Self {
            code: code.to_owned(),
            version: version as i32,
            editor: Some(serde_json::json!({
                "module_url":format!("/api/plugins/assets/{digest}/{code}.mjs"),
                "label":label
            })),
        })
    }
}

pub(crate) async fn document_formats(
    db: &mut PgConnection,
) -> Result<Vec<DocumentFormat>, sqlx::Error> {
    let policy = ProviderPolicy::from_env().map_err(|error| sqlx::Error::Protocol(error.into()))?;
    let mut formats = selected(db, policy, Selection::Documents).await?.documents;
    if policy.is_dev
        && super::samples::inventory(db, policy)
            .await?
            .get("sample.drawing")
            .is_some_and(|entry| entry["active"] == true)
    {
        formats.push(DocumentFormat {
            code: "sample.drawing".into(),
            version: 1,
            editor: None,
        });
    }
    Ok(formats)
}

pub(crate) async fn file_names(
    db: &mut PgConnection,
    protocol: &str,
) -> Result<Option<Vec<String>>, sqlx::Error> {
    let policy = ProviderPolicy::from_env().map_err(|error| sqlx::Error::Protocol(error.into()))?;
    Ok(selected(db, policy, Selection::Files)
        .await?
        .files
        .remove(protocol))
}
