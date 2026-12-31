use crate::app::inference::adapters::Adapter;

pub(crate) static PROVIDER_MANAGEMENT: crate::app::llm::provider_catalog::Management =
    crate::app::llm::provider_catalog::Management {
        catalog: &super::catalog::Resources,
        quota: Some(|base, key, management| Box::pin(super::catalog::quota(base, key, management))),
        ..crate::app::llm::provider_catalog::Management::DEFAULT
    };

pub(crate) static PROVIDER: Adapter = Adapter {
    specialties: &["music", "sound"],
    ..Adapter::DEFAULT
};
