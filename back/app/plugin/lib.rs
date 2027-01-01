mod core {
    pub use galaris_core_authorize as authorize;
    pub use galaris_core_buffers::allocation_capacity;
    pub use dbadmin;
    pub use galaris_core_events as events;
    pub use galaris_core_http as http;
    pub use galaris_core_settings as settings;
    pub use galaris_core_store as store;
    pub use galaris_core_user as user;
}

#[path = "."]
mod app {
    #[path = "mod.rs"]
    pub(crate) mod plugin;
}

pub use app::plugin::*;
