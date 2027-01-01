mod core {
    pub use galaris_core_websocket as websocket;
}

#[path = "mod.rs"]
mod signals;
pub use signals::*;
