mod core {
    pub use galaris_core_crypto as crypto;
    pub use dbadmin;
    pub use galaris_core_events as events;
}

#[path = "."]
mod app {
    #[path = "mod.rs"]
    pub(crate) mod documentation;
}

pub use app::documentation::*;
