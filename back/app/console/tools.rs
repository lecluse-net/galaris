use crate::app::tools::{State, Tool};

use serde_json::Value;

pub(crate) const STATUS: Tool = Tool {
    name: "console_status",
    description: "Check the configured SSH console, home, SFTP, and enhanced session support.",
    default: State::Enabled,
    conversation: false,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Operation {
    Exec,
    Start,
    Poll,
    Write,
    Stop,
}

impl Operation {
    pub(crate) const ALL: [Self; 5] =
        [Self::Exec, Self::Start, Self::Poll, Self::Write, Self::Stop];

    pub(crate) fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|op| op.name() == name)
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Exec => "console_exec",
            Self::Start => "console_start",
            Self::Poll => "console_poll",
            Self::Write => "console_write",
            Self::Stop => "console_stop",
        }
    }

    pub(crate) fn tool(self) -> &'static Tool {
        // The allowlist is executable code. The human inventory supplies only
        // descriptions and schemas, never the default execution policy.
        static TOOLS: std::sync::LazyLock<[Tool; 5]> = std::sync::LazyLock::new(|| {
            Operation::ALL.map(|operation| Tool {
                name: operation.name(),
                description: &declaration(operation.name()).description,
                default: if operation == Operation::Poll {
                    State::Enabled
                } else {
                    State::Ask
                },
                conversation: false,
            })
        });
        TOOLS
            .iter()
            .find(|tool| tool.name == self.name())
            .expect("allowlisted Console tool")
    }

    pub(crate) fn schema(self) -> Value {
        declaration(self.name()).schema.clone()
    }

}

#[derive(serde::Deserialize)]
struct Declaration {
    name: String,
    description: String,
    schema: Value,
}

fn declaration(name: &str) -> &'static Declaration {
    static DEFINITIONS: std::sync::LazyLock<Vec<Declaration>> = std::sync::LazyLock::new(|| {
        serde_json::from_str(super::TOOL_INVENTORY).expect("Console declarations")
    });
    DEFINITIONS.iter().find(|entry| entry.name == name).expect("missing Console declaration")
}
