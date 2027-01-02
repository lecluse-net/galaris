use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Tool,
    Resource,
    Prompt,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Tool => "tool",
            Self::Resource => "resource",
            Self::Prompt => "prompt",
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, sqlx::Type)]
#[serde(rename_all = "lowercase")]
#[sqlx(type_name = "text", rename_all = "lowercase")]
pub enum State {
    Default,
    Enabled,
    Disabled,
    Ask,
}

impl State {
    pub fn ordinary(self) -> bool {
        self != Self::Default
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Enabled => "enabled",
            Self::Disabled => "disabled",
            Self::Ask => "ask",
        }
    }
}

#[derive(Clone, Copy)]
pub struct Capability<'a> {
    pub name: &'a str,
    pub kind: Kind,
    pub default: State,
    pub native: bool,
}

#[derive(Clone, Copy, Serialize)]
pub struct Resolution<'a> {
    name: &'a str,
    capability_kind: Kind,
    pub connection_state: State,
    global_state: State,
    effective: bool,
    pub effective_state: State,
    default_state: State,
    policy_source: &'static str,
    state_source: &'static str,
    local_override_count: i64,
}

impl Resolution<'_> {
    /// Origin of the effective policy, shared with the durable admission journal.
    pub fn policy_source(&self) -> &'static str {
        self.policy_source
    }
}

pub fn project(
    capability: Capability<'_>,
    own: Option<State>,
    global: Option<State>,
    count: i64,
) -> Resolution<'_> {
    let (effective_state, policy_source, state_source) = if let Some(state) = own {
        (state, "connection", "connection")
    } else if let Some(state) = global {
        (state, "tool", "tool")
    } else {
        (
            capability.default,
            "software",
            if capability.native {
                "native_default"
            } else {
                "external_default"
            },
        )
    };
    Resolution {
        name: capability.name,
        capability_kind: capability.kind,
        connection_state: own.unwrap_or(State::Default),
        global_state: global.unwrap_or(State::Default),
        effective: effective_state != State::Disabled,
        effective_state,
        default_state: capability.default,
        policy_source,
        state_source,
        local_override_count: count,
    }
}

pub type ToolSettings = BTreeMap<String, (Option<State>, Option<State>)>;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Skill {
    pub name: String,
    pub description: String,
    pub eager: bool,
    pub source: Identity,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Identity {
    pub package_id: i32,
    pub source_code: String,
    pub private_owner: Option<i32>,
    pub revision: i32,
}

#[derive(Debug, Eq, PartialEq)]
pub struct Tool {
    pub name: &'static str,
    pub description: &'static str,
    pub default: State,
    pub conversation: bool,
}

impl Tool {
    pub fn capability(&self) -> Capability<'static> {
        Capability {
            name: self.name,
            kind: Kind::Tool,
            default: self.default,
            native: true,
        }
    }
}


pub const fn read(name: &'static str, description: &'static str) -> Tool {
    Tool {
        name,
        description,
        default: State::Enabled,
        conversation: true,
    }
}

pub const fn action(name: &'static str, description: &'static str, conversation: bool) -> Tool {
    Tool {
        name,
        description,
        default: State::Ask,
        conversation,
    }
}

/// Discovery can mark a binding as requiring a decision. This never grants
/// permission to dispatch it. Other callers only accept enabled functions.
#[derive(Default)]
pub struct ConversationApproval {
    pub available: bool,
    pub required: bool,
}
