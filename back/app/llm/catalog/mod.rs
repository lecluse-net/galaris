//! Provider metadata and management contracts shared with provider adapters.
pub mod resources;
pub mod specialized;

pub use super::definitions::{ConfigurationField, ManagedProvider};

pub struct Management {
    pub metadata_key: bool,
    pub catalog: &'static dyn specialized::Catalog,
    pub quota: Option<specialized::Quota>,
    pub management_key: bool,
    pub account: Option<specialized::Account>,
    pub alias: fn(&mut serde_json::Value, &str, &str),
    pub lookup: fn(&str) -> &str,
    pub catalog_base: fn(&str) -> std::borrow::Cow<'_, str>,
}

impl Management {
    pub const DEFAULT: Self = Self {
        metadata_key: false,
        catalog: &specialized::Standard,
        quota: None,
        management_key: false,
        account: None,
        alias: |_, _, _| {},
        lookup: |id| id,
        catalog_base: |base| std::borrow::Cow::Borrowed(base),
    };
}

pub struct ProviderProfile {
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
