//! Reusable MCP identities owned by the managed-runtime credential store.

mod system_token;

pub use system_token::{SystemToken, ensure_system_token};
