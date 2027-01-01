//! Shared declaration catalogues for agent execution. Configuration
//! is read at admission. A run, room, approval or VNC grant never enters a key.
mod contracts;
pub use contracts::*;
use crate::core::store::Store;
use sqlx::{PgConnection, PgPool};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Destination {
    Chat,
    Work,
}

pub type Accounts = Vec<(i32, i32, String, ToolSettings)>;
pub type Load<'a, T> = std::pin::Pin<Box<dyn Future<Output = Result<T, sqlx::Error>> + Send + 'a>>;

/// Supplied once by server composition. No run-specific grants enter the catalogue.
pub struct Sources {
    pub settings: for<'a> fn(&'a mut PgConnection, i32) -> Load<'a, Accounts>,
    pub declarations: fn(&str) -> Vec<&'static Tool>,
    pub active_shared_codes: for<'a> fn(&'a mut PgConnection, i32, bool) -> Load<'a, Vec<String>>,
    pub skills: for<'a> fn(&'a mut PgConnection, i32) -> Load<'a, Vec<Skill>>,
}

#[derive(Clone, Copy)]
pub struct Tools<'a> {
    pub sources: &'static Sources,
    pub pool: &'a PgPool,
    pub agent: i32,
    pub destination: Destination,
}

pub struct ConfiguredTool {
    pub account: (i32, i32),
    pub tool: &'static Tool,
    pub policy: Resolution<'static>,
}

type Key = (i32, Destination);
static TOOLS: Store<Key, Vec<ConfiguredTool>> = Store::reference_keys(
    &["agents", "services", "connections", "service_function_state", "connection_function_state"],
);
static SKILLS: Store<Key, Vec<Skill>> = Store::reference_keys(
    &["agents", "skills", "agent_skills", "skill_categories", "agent_skill_categories", "params"],
);

impl Tools<'_> {
    async fn load_tools(self, db: &mut PgConnection) -> Result<Vec<ConfiguredTool>, sqlx::Error> {
        let config = (self.sources.settings)(db, self.agent).await?;
        let mut list = Vec::new();
        for (service, connection, code, settings) in config {
            for tool in (self.sources.declarations)(&code) {
                if self.destination == Destination::Chat && !tool.conversation {
                    continue;
                }
                let (local, global) = settings.get(tool.name).copied().unwrap_or_default();
                let policy = project(tool.capability(), local, global, 0);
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
    pub async fn get_tools(
        self, db: &mut PgConnection,
    ) -> Result<Arc<Vec<ConfiguredTool>>, sqlx::Error> {
        let reader = tokio::sync::Mutex::new(db);
        TOOLS.get_or_try_init(self.pool, (self.agent, self.destination), || async {
            self.load_tools(&mut **reader.lock().await).await
        }).await
    }

    pub async fn get_skills(
        self, db: &mut PgConnection,
    ) -> Result<Arc<Vec<Skill>>, sqlx::Error> {
        let reader = tokio::sync::Mutex::new(db);
        SKILLS.get_or_try_init(self.pool, (self.agent, self.destination), || async {
            (self.sources.skills)(&mut **reader.lock().await, self.agent).await
        }).await
    }
}

#[cfg(test)]
mod tests;
