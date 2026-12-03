//! Metadata from the existing FileShare tool declarations, not stored overrides.
//!
//! The Connection route's parity test compares every entry to the incumbent
//! Services discovery. It never uses this list to admit a tool execution.

use std::{collections::BTreeMap, sync::OnceLock};
use serde::Deserialize;

use crate::function_policy::State;

#[derive(Deserialize)]
pub struct Definition {
    pub name: String,
    pub description: String,
    #[serde(rename = "default")]
    pub default_state: State,
    conversation_policy: Option<String>,
}

impl Definition {
    pub fn conversation_enabled(&self) -> bool {
        static BUILTIN: OnceLock<BTreeMap<String, Vec<String>>> = OnceLock::new();
        let configured = BUILTIN.get_or_init(|| {
            serde_json::from_str(include_str!("conversation_tool_catalog.json"))
                .expect("compiled Conversation tool catalogue")
        });
        self.conversation_policy.as_deref() != Some("forbidden")
            && configured.get("file_sharing").is_some_and(|tools| tools.contains(&self.name))
    }
}

pub fn definitions() -> &'static [Definition] {
    static DEFINITIONS: OnceLock<Vec<Definition>> = OnceLock::new();
    DEFINITIONS.get_or_init(|| {
        serde_json::from_str(include_str!("file_share_function_catalogue.json"))
            .expect("compiled FileShare function metadata")
    })
}
