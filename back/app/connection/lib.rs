//! Connection administration, account policies and runtime settings.
mod core {
    pub use galaris_core_authorize as authorize;
    pub use galaris_core_crypto as crypto;
    pub use galaris_core_editorial::decimal_digit;
    pub use galaris_core_events as events;
    pub use galaris_core_http as http;
    pub use galaris_core_outbound_https as outbound_https;
    pub use galaris_core_settings as settings;
    pub use galaris_core_store as store;
    #[cfg(test)]
    pub use galaris_core_tls as tls;
    pub use galaris_core_user as user;
    pub use galaris_core_websocket as websocket;
}

#[path = "."]
mod app {
    #[path = "mod.rs"]
    pub(crate) mod connection;
    pub use galaris_app_agent as agent;
    pub use galaris_app_share as share;
    pub use galaris_app_tools as tools;
}

pub use app::connection::*;
