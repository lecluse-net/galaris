mod core {
    pub use galaris_core_tls as tls;
}
#[path = "mod.rs"]
mod rest;
pub use rest::*;
