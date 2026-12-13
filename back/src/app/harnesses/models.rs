use crate::core::dbadmin::model::{Column as C, Index as I, Model};

pub(super) const MODELS: &[&Model] = &[
    &AGENT_HARNESSES,
    &HARNESS_EXECUTION_CONFIGURATIONS,
    &HARNESSES,
];

const AGENT_HARNESSES: Model = Model {
    table: "agent_harnesses",
    columns: &[
        C::required("id", "uuid"),
        C::required("agent_id", "integer"),
        C::optional("harness_id", "uuid"),
        C::required("provider_code", "varchar(100)").default("'openai_messages'"),
        C::required("lifecycle_status", "varchar(30)").default("'absent'"),
        C::required("revision", "integer").default("'1'"),
        C::optional("runtime_base_url", "varchar(2000)"),
        C::optional("runtime_model", "varchar(500)"),
        C::optional("runtime_token_encrypted", "text"),
        C::required("capabilities", "jsonb").default("'[]'::jsonb"),
        C::required("provider_metadata", "jsonb").default("'{}'::jsonb"),
        C::optional("last_error", "text"),
    ],
    constraints: &[
        "CONSTRAINT ck_agent_harnesses_lifecycle_status CHECK (lifecycle_status IN ('absent', 'provisioning', 'ready', 'deprovisioning', 'error'))",
        "CONSTRAINT ck_agent_harnesses_revision_positive CHECK (revision >= 1)",
        "CONSTRAINT ck_agent_harnesses_selection_kind CHECK ((provider_code = 'openai_messages' AND harness_id IS NOT NULL) OR (provider_code <> 'openai_messages' AND harness_id IS NULL))",
        "CONSTRAINT uq_agent_harnesses_agent_id UNIQUE (agent_id)",
        "PRIMARY KEY (id)",
    ],
    foreign_keys: &[
        "CONSTRAINT fk_agent_harnesses_agent_id FOREIGN KEY (agent_id) REFERENCES agents (id) ON DELETE CASCADE",
        "CONSTRAINT fk_agent_harnesses_harness_id FOREIGN KEY (harness_id) REFERENCES harnesses (id) ON DELETE RESTRICT",
    ],
    indexes: &[
        I::new("ix_agent_harnesses_agent_id", &["agent_id"]),
        I::new("ix_agent_harnesses_harness_id", &["harness_id"]),
    ],
};

const HARNESS_EXECUTION_CONFIGURATIONS: Model = Model {
    table: "harness_execution_configurations",
    columns: &[
        C::required("id", "uuid"),
        C::required("provider_code", "varchar(100)"),
        C::required("revision", "integer"),
        C::required("policy", "jsonb"),
        C::required("created_at", "timestamptz").default("now()"),
        C::optional("created_by", "integer"),
        C::optional("updated_at", "timestamptz"),
        C::optional("updated_by", "integer"),
        C::optional("deleted_at", "timestamptz"),
        C::optional("deleted_by", "integer"),
    ],
    constraints: &[
        "CONSTRAINT ck_harness_execution_configuration_revision CHECK (revision >= 1)",
        "PRIMARY KEY (id)",
        "UNIQUE (provider_code)",
    ],
    foreign_keys: &[
        "FOREIGN KEY (created_by) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (deleted_by) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (updated_by) REFERENCES users (id) ON DELETE SET NULL",
    ],
    indexes: &[],
};

const HARNESSES: Model = Model {
    table: "harnesses",
    columns: &[
        C::required("id", "uuid"),
        C::required("name", "varchar(200)"),
        C::required("provider_code", "varchar(100)"),
        C::required("driver_code", "varchar(100)"),
        C::required("enabled", "boolean").default("'false'"),
        C::optional("base_url", "varchar(2000)"),
        C::optional("model", "varchar(500)"),
        C::optional("api_token_encrypted", "text"),
        C::required("revision", "integer").default("'1'"),
        C::required("settings", "jsonb").default("'{}'::jsonb"),
        C::required("capabilities", "jsonb").default("'[]'::jsonb"),
        C::optional("last_error", "text"),
        C::required("created_at", "timestamptz").default("now()"),
        C::optional("created_by", "integer"),
        C::optional("updated_at", "timestamptz"),
        C::optional("updated_by", "integer"),
        C::optional("deleted_at", "timestamptz"),
        C::optional("deleted_by", "integer"),
    ],
    constraints: &[
        "CONSTRAINT ck_harnesses_openai_messages_only CHECK (provider_code = 'openai_messages')",
        "CONSTRAINT ck_harnesses_revision_positive CHECK (revision >= 1)",
        "PRIMARY KEY (id)",
    ],
    foreign_keys: &[
        "FOREIGN KEY (created_by) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (deleted_by) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (updated_by) REFERENCES users (id) ON DELETE SET NULL",
    ],
    indexes: &[I::new("ix_harnesses_provider_code", &["provider_code"])],
};
