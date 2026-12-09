use crate::app::llm::provider_catalog::ProviderProfile;
pub(crate) mod generation;
use crate::modules::Module;

pub(crate) const PROVIDER_PROFILE: ProviderProfile = ProviderProfile {
    code: "byteplus",
    display_name: "BytePlus LAS",
    provider_type: "byteplus",
    auth_type: "api_key",
    base_url: "https://operator.las.ap-southeast-1.bytepluses.com/api/v1",
    token_url: Some("https://console.byteplus.com/las"),
    documentation_url: "https://docs.byteplus.com/en/docs/byteplus_las/video_gen_enhanced",
    icon: "movie",
    color: "blue",
    models_dev_id: None,
    supports_transcription: false,
    aliases: &[],
    capabilities: &["video_generation"],
    configuration_fields: &[],
    management_key_url: None,
};

pub(crate) const MODULE: Module = Module::new("bridge.byteplus");
