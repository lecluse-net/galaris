mod core {
    pub use galaris_core_buffers as buffers;
    pub use galaris_core_http as http;
    pub use galaris_core_params as params;
    pub use galaris_core_settings as settings;
    pub use galaris_core_tls as tls;
    pub use galaris_core_util as util;
    pub use buffers::allocation_capacity;
}

mod bridge {
    pub(crate) use super::nextcloud;
}

#[path = "mod.rs"]
mod nextcloud;
pub use nextcloud::*;
