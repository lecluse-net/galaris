#[path = "."]
mod app {
    #[path = "mod.rs"]
    pub(crate) mod dispatch;
}

pub use app::dispatch::*;
