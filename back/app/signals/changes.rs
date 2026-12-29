//! Bind typed application facts to the small projections they can change.
//! Coalesce a whole transaction, including cascades and imports, into one
//! existing realtime notice. Never put subject IDs or values in this payload.
use crate::core::{events::Fact, store, websocket};
use sqlx::PgConnection;

#[derive(Default)]
pub(crate) struct Changes {
    tables: Vec<&'static str>,
    listeners: bool,
    settings: bool,
}

impl Changes {
    pub(crate) fn track(&mut self, fact: Fact) {
        use Fact::*;
        let tables: &[&'static str] = match fact {
            SettingsUpdated | SettingsReset => {
                self.settings = true;
                &["params"]
            }
            AgentTitleCreated | AgentTitleDeleted | AgentTitleUpdated => &["titles", "agents"],
            AgentTeamJoined | AgentTeamLeft => &["agent_teams"],
            TeamCreated | TeamUpdated | TeamArchived => &["agent_groups", "agent_teams"],
            // Membership, role assignments and permission edges are always
            // checked live. They do not change the label catalogues.
            RoleCreated | RoleUpdated | RoleDeleted => &["roles"],
            AgentCreated | AgentUpdated | AgentArchived | AgentDriverChanged
            | AgentManagerChanged => {
                self.listeners = true;
                &["agents", "agent_teams", "connections", "connection_params"]
            }
            LlmProviderRemoved | LlmProviderProfileRemoved => {
                &["llm_profiles", "llms", "llm_providers", "agents", "params"]
            }
            UserActivated | UserDeactivated | UserDeleted => {
                self.listeners = true;
                &[
                    "users",
                    "agents",
                    "connections",
                    "connection_params",
                    "agent_groups",
                    "agent_teams",
                ]
            }
            _ => match fact.source() {
                "user" => &["users"],
                "agent" => &["agents"],
                "connection" => {
                    self.listeners = true;
                    &["connections", "connection_params"]
                }
                "services" => {
                    self.listeners = true;
                    &["services", "connections", "connection_params"]
                }
                "plugin" => &[
                    "services",
                    "connections",
                    "connection_params",
                    "skills",
                    "skill_categories",
                ],
                "skill" => &["skills", "skill_categories"],
                "harnesses" => &["harness_execution_configurations", "agents"],
                "llm" => &["llm_profiles", "llms", "llm_providers"],
                _ => return,
            },
        };
        for table in tables {
            if !self.tables.contains(table) {
                self.tables.push(table);
            }
        }
    }

    pub(crate) async fn stage(&self, db: &mut PgConnection) -> Result<(), sqlx::Error> {
        let name = if self.settings {
            "settings.wake"
        } else if self.listeners {
            "listeners.wake"
        } else if self.tables.is_empty() {
            return Ok(());
        } else {
            return store::stage(db, &self.tables).await;
        };
        websocket::notify(db, name, None, serde_json::json!(self.tables)).await
    }

    pub(crate) fn committed(&self) {
        store::committed(&self.tables);
    }
}
