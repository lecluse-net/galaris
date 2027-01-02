//! Browser sessions, network admission, rendering and web search.
mod core {
    pub use galaris_core_authorize as authorize;
    pub use galaris_core_events as events;
    pub use galaris_core_http as http;
    pub use galaris_core_params as params;
    pub use galaris_core_user as user;
    #[cfg(test)]
    pub use galaris_core_tls as tls;
}

mod app {
    pub use galaris_app_agent as agent;
    pub use galaris_app_connection as connection;
    pub use galaris_app_signals as signals;
}

#[path = "mod.rs"]
mod browser;
pub use browser::*;
