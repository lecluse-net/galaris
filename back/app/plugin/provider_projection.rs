//! Effective signed LLM provider declarations. This registry cannot open a provider.

use std::collections::BTreeSet;

use galaris_database::{Error, PgConnection};

use crate::{
    admin::{CatalogueRevocations, Rejection},
    bundles::VerifiedArchive,
    document_projection::HostPolicy,
    manifest::Manifest,
    registry_read::selected_executables,
};

/// A pure definition validator supplied by the LLM owner at composition.
pub type Validate = fn(&str) -> Result<(), &'static str>;

pub struct Profile {
    pub code: String,
    pub label_en: String,
    pub source: String,
}

pub struct Selection {
    pub digest: String,
    pub profiles: Vec<Profile>,
}

pub struct ResolvedProfile {
    pub digest: String,
    pub profile: Profile,
}

pub(super) fn qualify(
    bundle: &VerifiedArchive,
    validate: Validate,
) -> Result<Vec<Profile>, &'static str> {
    // Archive member digests were verified before admission. Preserve the
    // contribution order rather than enumerating the ZIP's member paths.
    bundle
        .parsed
        .provider_labels()
        .map(|(code, label_en)| {
            let bytes = bundle
                .member(&format!("backend/{code}.json"))
                .ok_or("Missing signed provider definition")?;
            let source =
                std::str::from_utf8(bytes).map_err(|_| "Provider definition must be UTF-8")?;
            validate(source)?;
            Ok(Profile {
                code: code.to_owned(),
                label_en: label_en.to_owned(),
                source: source.to_owned(),
            })
        })
        .collect()
}

pub(super) async fn check_conflicts(
    db: &mut PgConnection,
    policy: &HostPolicy,
    revocations: &CatalogueRevocations,
    plugin: &str,
    candidate: &[Profile],
    validate: Validate,
) -> Result<(), Rejection> {
    // Built-in provider codes are unqualified. A signed code is required to
    // be namespaced to its plugin, but two nested plugin namespaces can still
    // claim the same code. Check other selected format-3 releases, including
    // mixed releases admitted previously by the hybrid host.
    let codes = candidate
        .iter()
        .map(|item| item.code.as_str())
        .collect::<BTreeSet<_>>();
    let existing = selected_executables(
        db,
        policy,
        revocations,
        None,
        |manifest| {
            manifest.identity().0 != plugin
                && manifest
                    .provider_labels()
                    .any(|(code, _)| codes.contains(code))
        },
        move |bundle| qualify(bundle, validate).ok().map(drop),
    )
    .await
    .map_err(|error| Rejection::Storage("read signed provider ownership", error))?;
    if !existing.is_empty() {
        return Err(Rejection::Activation(
            "prepare LLM provider registry",
            "A provider profile code is already selected",
        ));
    }
    Ok(())
}

/// Revocation, publisher trust, live host compatibility and the activation
/// receipt are rechecked on every read. Configuration, credentials and all
/// external IO beyond the local signed watermark/registry are out of scope.
pub async fn read(
    db: &mut PgConnection,
    policy: &HostPolicy,
    revocations: &CatalogueRevocations,
    digest: Option<&str>,
    validate: Validate,
) -> Result<Vec<Selection>, Error> {
    selected_executables(
        db,
        policy,
        revocations,
        digest,
        Manifest::contains_only_native_providers,
        move |bundle| {
            Some(Selection {
                digest: bundle.digest.clone(),
                profiles: qualify(bundle, validate).ok()?,
            })
        },
    )
    .await
}

/// Reverify the exact code from an effective signed archive without opening
/// unrelated archives. Never infer identity from a URL.
pub async fn resolve(
    db: &mut PgConnection,
    policy: &HostPolicy,
    revocations: &CatalogueRevocations,
    code: &str,
    validate: Validate,
) -> Result<Option<ResolvedProfile>, Error> {
    let mut matches = selected_executables(
        db,
        policy,
        revocations,
        None,
        |manifest| {
            manifest.contains_only_native_providers()
                && manifest.provider_labels().any(|(name, _)| name == code)
        },
        move |bundle| {
            Some(Selection {
                digest: bundle.digest.clone(),
                profiles: qualify(bundle, validate).ok()?,
            })
        },
    )
    .await?;
    if matches.len() > 1 {
        return Err(Error::Protocol("Ambiguous signed provider code".into()));
    }
    Ok(matches.pop().and_then(|selection| {
        let profile = selection
            .profiles
            .into_iter()
            .find(|profile| profile.code == code)?;
        Some(ResolvedProfile {
            digest: selection.digest,
            profile,
        })
    }))
}
