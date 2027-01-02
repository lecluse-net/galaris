mod core {
    pub use galaris_core_http as http;
    #[cfg(test)]
    pub use galaris_core_tls as tls;
}

#[path = "mod.rs"]
mod protocol;
pub use protocol::*;
