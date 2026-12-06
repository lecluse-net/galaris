use crate::core::dbadmin::model::{Column as C, Index as I, Model};

pub(super) const MODELS: &[&Model] = &[&AGENT_MCP_TOKENS];

const AGENT_MCP_TOKENS: Model = Model {
    table: "agent_mcp_tokens",
    columns: &[
        C::required("id", "serial"),
        C::required("agent_id", "integer"),
        C::optional("label", "varchar(100)"),
        C::required("token_encrypted", "varchar"),
        C::required("token_hash", "varchar(64)"),
        C::required("enabled", "boolean"),
        C::required("hidden", "boolean").default("'false'"),
        C::required("created_at", "timestamptz").default("now()"),
    ],
    constraints: &["PRIMARY KEY (id)"],
    foreign_keys: &["FOREIGN KEY (agent_id) REFERENCES agents (id) ON DELETE CASCADE"],
    indexes: &[
        I::new("ix_agent_mcp_tokens_agent_id", &["agent_id"]),
        I::new("ix_agent_mcp_tokens_id", &["id"]),
        I::unique("ix_agent_mcp_tokens_token_hash", &["token_hash"]),
    ],
};
