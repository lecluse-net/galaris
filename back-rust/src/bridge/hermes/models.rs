use crate::core::dbadmin::model::{Column as C, Index as I, Model};

pub(super) const MODELS: &[&Model] = &[&HERMES_AGENT_CONFIGS, &HERMES_SESSION_BINDINGS];

const HERMES_AGENT_CONFIGS: Model = Model {
    table: "hermes_agent_configs",
    columns: &[
        C::required("agent_id", "integer"),
        C::optional("url", "varchar"),
        C::optional("api_key", "text"),
        C::required("model", "varchar").default("'hermes-agent'"),
        C::required("use_galaris_llm", "boolean").default("'true'"),
        C::optional("api_port", "integer"),
        C::required("dashboard_enabled", "boolean").default("'false'"),
        C::optional("dashboard_port", "integer"),
        C::optional("dashboard_username", "varchar"),
        C::optional("dashboard_password_hash", "text"),
        C::optional("config", "text"),
        C::optional("compose", "text"),
        C::optional("mcp_token", "text"),
        C::required("data_env", "jsonb").default("'{}'::jsonb"),
        C::required("created_at", "timestamptz").default("now()"),
        C::required("updated_at", "timestamptz").default("now()"),
    ],
    constraints: &["PRIMARY KEY (agent_id)"],
    foreign_keys: &["FOREIGN KEY (agent_id) REFERENCES agents (id) ON DELETE CASCADE"],
    indexes: &[],
};

const HERMES_SESSION_BINDINGS: Model = Model {
    table: "hermes_session_bindings",
    columns: &[
        C::required("id", "serial"),
        C::required("agent_id", "integer"),
        C::required("scope_hash", "varchar(64)"),
        C::required("message_platform", "varchar(100)"),
        C::required("conversation_key", "text"),
        C::required("session_id", "varchar(256)"),
        C::required("created_at", "timestamptz").default("now()"),
        C::required("updated_at", "timestamptz").default("now()"),
    ],
    constraints: &[
        "CONSTRAINT uq_hermes_session_binding_scope UNIQUE (agent_id, scope_hash)",
        "PRIMARY KEY (id)",
    ],
    foreign_keys: &["FOREIGN KEY (agent_id) REFERENCES agents (id) ON DELETE CASCADE"],
    indexes: &[
        I::new("ix_hermes_session_bindings_agent_id", &["agent_id"]),
        I::new("ix_hermes_session_bindings_id", &["id"]),
    ],
};
