//! Provider definitions are owned by their bridges. Rows are configured connections.

use crate::modules::MANAGED_LLM_PROVIDERS;

#[cfg(any(test, galaris_coverage))]
pub(crate) use super::catalog::ConfigurationField;
pub(crate) use super::catalog::{ManagedProvider, Management, ProviderProfile};

pub(crate) fn management(code: Option<&str>) -> &'static Management {
    code.and_then(by_code)
        .map_or(&Management::DEFAULT, |profile| profile.adapter)
}

pub(crate) struct InitialCatalog {
    pub provider: &'static ProviderProfile,
    pub models: &'static [super::definitions::InitialModel],
    pub selections: &'static [(&'static str, &'static str)],
}

pub(crate) use crate::modules::LLM_PROFILES as PROFILES;

pub(crate) fn by_code(code: &str) -> Option<&'static ProviderProfile> {
    PROFILES
        .iter()
        .copied()
        .find(|profile| profile.code == code)
}

pub(crate) fn by_endpoint(endpoint: &str) -> Option<&'static ProviderProfile> {
    let endpoint = endpoint.trim().trim_end_matches('/');
    PROFILES.iter().copied().find(|profile| {
        std::iter::once(profile.base_url)
            .chain(profile.aliases.iter().copied())
            .any(|candidate| {
                candidate
                    .trim_end_matches('/')
                    .eq_ignore_ascii_case(endpoint)
            })
    })
}

pub(crate) fn managed(kind: &str) -> Option<&'static ManagedProvider> {
    MANAGED_LLM_PROVIDERS
        .iter()
        .copied()
        .find(|provider| provider.code == kind)
}

pub(crate) fn managed_connection(
    kind: &str,
    code: Option<&str>,
) -> Option<&'static ManagedProvider> {
    managed(kind).or_else(|| code.and_then(managed))
}

pub(crate) static MANAGED_TYPES: std::sync::LazyLock<Vec<&str>> = std::sync::LazyLock::new(|| {
    MANAGED_LLM_PROVIDERS
        .iter()
        .map(|provider| provider.code)
        .collect()
});
