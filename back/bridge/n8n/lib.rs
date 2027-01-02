mod core {
    pub use galaris_core_authorize as authorize;
    pub use galaris_core_crypto as crypto;
    pub use galaris_core_http as http;
    pub use galaris_core_params as params;
    pub use galaris_core_tls as tls;
    pub use galaris_core_user as user;
}

mod app {
    pub use galaris_app_process as process;
}

#[path = "mod.rs"]
mod n8n;
pub use n8n::*;

#[cfg(test)]
#[path = "tests/settings.rs"]
mod external_provider_fixture;
