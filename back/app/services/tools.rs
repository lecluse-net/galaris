//! Shared declaration catalogues for agent execution. Configuration
//! is read at admission. A run, room, approval or VNC grant never enters a key.
use super::native_capabilities::{self as caps, Tool};
use crate::app::{connection::capabilities::{self, Resolution, State}, skill::runtime};
use crate::core::store::Store;
use sqlx::{PgConnection, PgPool};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) enum Destination {
    Chat,
    Work,
}

#[derive(Clone, Copy)]
pub(crate) struct Tools<'a> {
    pub pool: &'a PgPool,
    pub agent: i32,
    pub destination: Destination,
}

pub(crate) struct ConfiguredTool {
    pub account: (i32, i32),
    pub tool: &'static Tool,
    pub policy: Resolution<'static>,
}

type Key = (i32, Destination);
static TOOLS: Store<Key, Vec<ConfiguredTool>> = Store::reference_keys(
    &["agents", "services", "connections", "service_function_state", "connection_function_state"],
);
static SKILLS: Store<Key, Vec<runtime::Skill>> = Store::reference_keys(
    &["agents", "skills", "agent_skills", "skill_categories", "agent_skill_categories", "params"],
);

impl Tools<'_> {
    async fn load_tools(self, db: &mut PgConnection) -> Result<Vec<ConfiguredTool>, sqlx::Error> {
        let config = capabilities::agent_tool_settings(db, self.agent).await?;
        let mut list = Vec::new();
        for (service, connection, code, settings) in config {
            for tool in caps::for_configuration(&code, false) {
                if self.destination == Destination::Chat && !tool.conversation {
                    continue;
                }
                let (local, global) = settings.get(tool.name).copied().unwrap_or_default();
                let policy = capabilities::project(tool.capability(), local, global, 0);
                if policy.effective_state != State::Disabled {
                    list.push(ConfiguredTool { account: (service, connection), tool, policy });
                }
            }
        }
        Ok(list)
    }

    // These reads run at admission, before tool effects. Use the existing
    // transaction even on a miss, so a busy pool cannot deadlock on itself.
    // Store can retry a loader after invalidation, hence the reborrow.
    pub(crate) async fn get_tools(
        self, db: &mut PgConnection,
    ) -> Result<Arc<Vec<ConfiguredTool>>, sqlx::Error> {
        let reader = tokio::sync::Mutex::new(db);
        TOOLS.get_or_try_init(self.pool, (self.agent, self.destination), || async {
            self.load_tools(&mut **reader.lock().await).await
        }).await
    }

    pub(crate) async fn get_skills(
        self, db: &mut PgConnection,
    ) -> Result<Arc<Vec<runtime::Skill>>, sqlx::Error> {
        let reader = tokio::sync::Mutex::new(db);
        SKILLS.get_or_try_init(self.pool, (self.agent, self.destination), || async {
            runtime::catalogue(&mut **reader.lock().await, self.agent, true, None).await
        }).await
    }
}
