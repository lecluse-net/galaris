//! Admission for the internal SSH Console account.
use super::*;
use crate::app::orchestration::checkpoint::effects::EffectPolicy;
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

    pub(crate) fn effect(self) -> EffectPolicy {
        match self {
            Self::Exec | Self::Start | Self::Write => EffectPolicy::NonIdempotent,
            Self::Poll | Self::Stop => EffectPolicy::Idempotent,
        }
    }
}

fn declaration(name: &str) -> &'static crate::app::services::inventory_router::Definition {
    crate::app::services::inventory_router::definitions()
        .iter()
        .find(|entry| entry.service == "console" && entry.name == name)
        .expect("missing Console declaration")
}

pub(crate) async fn require_execution(
    tx: &mut Transaction<'_, Postgres>,
    driver: &str,
) -> Result<(), InferenceError> {
    let policy = load_for_execution(tx, driver)
        .await
        .map_err(|error| match error {
            ReadError::Database(_) => InferenceError::Storage,
            ReadError::InvalidStoredPolicy => InferenceError::Forbidden,
        })?;
    if ["execute", "console_execution"]
        .iter()
        .any(|name| policy.disabled_capabilities.contains(*name))
    {
        return Err(InferenceError::Forbidden);
    }
    Ok(())
}

async fn account(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
) -> Result<(i32, i32), InferenceError> {
    lock_active_manager(tx, agent).await?;
    require_execution(tx, "internal").await?;
    lock_native_account(tx, agent, "console").await
}

pub(crate) async fn status_account(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
) -> Result<(i32, i32), InferenceError> {
    let (service, connection) = account(tx, agent).await?;
    require_enabled(tx, service, connection, &STATUS).await?;
    Ok((service, connection))
}

/// Sealed Work receipts carry only a hash of the stored account. Changing
/// host, pin, credential, service schema or active release invalidates it.
pub(crate) async fn binding(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
) -> Result<(i32, i32, [u8; 32]), InferenceError> {
    let (service, connection) = account(tx, agent).await?;
    let binding = crate::app::console::account_binding(tx, agent, service, connection)
        .await
        .map_err(|_| InferenceError::Storage)?
        .ok_or(InferenceError::Forbidden)?;
    Ok((service, connection, binding))
}
