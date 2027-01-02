mod core {
    pub use galaris_core_crypto as crypto;
    pub use dbadmin;
    pub use galaris_core_events as events;
    #[cfg(test)]
    pub use galaris_core_database as database;
    #[cfg(test)]
    pub use galaris_core_settings as settings;
}

#[path = "."]
mod app {
    #[path = "mod.rs"]
    pub(crate) mod documentation;
}

pub use app::documentation::*;
