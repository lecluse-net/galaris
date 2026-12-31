//! Provider definitions are owned by their bridges. Rows are configured connections.

use serde::Serialize;

use crate::modules::MANAGED_LLM_PROVIDERS;

#[derive(Serialize)]
pub(crate) struct ConfigurationField {
    pub key: &'static str,
    pub label: &'static str,
    pub required: bool,
    pub placeholder: Option<&'static str>,
}

pub(crate) struct Management {
    pub metadata_key: bool,
    pub catalog: &'static dyn crate::app::llm::provider_specialized::Catalog,
    pub quota: Option<crate::app::llm::provider_specialized::Quota>,
    pub management_key: bool,
    pub account: Option<crate::app::llm::provider_specialized::Account>,
    pub alias: fn(&mut serde_json::Value, &str, &str),
    pub lookup: fn(&str) -> &str,
    pub catalog_base: fn(&str) -> std::borrow::Cow<'_, str>,
}

impl Management {
    pub const DEFAULT: Self = Self {
        metadata_key: false,
        catalog: &crate::app::llm::provider_specialized::Standard,
        quota: None,
        management_key: false,
        account: None,
        alias: |_, _, _| {},
        lookup: |id| id,
        catalog_base: |base| std::borrow::Cow::Borrowed(base),
    };
}

pub(crate) fn management(code: Option<&str>) -> &'static Management {
    code.and_then(by_code)
        .map_or(&Management::DEFAULT, |profile| profile.adapter)
}

pub(crate) struct ProviderProfile {
    pub adapter: &'static Management,
    pub code: &'static str,
    pub display_name: &'static str,
    pub provider_type: &'static str,
    pub auth_type: &'static str,
    pub base_url: &'static str,
    pub token_url: Option<&'static str>,
    pub documentation_url: &'static str,
    pub icon: &'static str,
    pub color: &'static str,
    pub models_dev_id: Option<&'static str>,
    pub supports_transcription: bool,
    pub aliases: &'static [&'static str],
    pub capabilities: &'static [&'static str],
    pub configuration_fields: &'static [ConfigurationField],
    pub management_key_url: Option<&'static str>,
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

/// User-configured servers that expose model management and a Chat transport.
/// These connections have no fixed catalog URL or mandatory API key.
#[derive(Debug)]
pub(crate) struct ManagedProvider {
    pub code: &'static str,
    pub capabilities: &'static [&'static str],
    pub catalog_url: fn(&str) -> String,
    pub catalog_request: fn(reqwest::RequestBuilder) -> reqwest::RequestBuilder,
    pub models: fn(serde_json::Value, &str) -> Option<Vec<serde_json::Value>>,
    pub manage: fn(&reqwest::Client, &str, &str, bool) -> reqwest::RequestBuilder,
    pub management_failure: &'static str,
    pub management_rejection: &'static str,
}

impl PartialEq for ManagedProvider {
    fn eq(&self, other: &Self) -> bool {
        self.code == other.code
    }
}

impl Eq for ManagedProvider {}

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

pub(crate) struct InitialModel {
    pub code: &'static str,
    pub name: &'static str,
    pub label: &'static str,
    pub capabilities: &'static [&'static str],
    pub context: Option<i32>,
    pub input: &'static [&'static str],
    pub output: &'static [&'static str],
}
