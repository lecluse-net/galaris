use crate::core::dbadmin::model::{Column as C, Index as I, Model};

pub(super) const MODELS: &[&Model] = &[
    &DESKTOP_MCP_RELAYS,
    &DESKTOP_MCP_REQUESTS,
    &RUNTIME_ACTION_PERMISSIONS,
    &RUNTIME_RUN_GRANTS,
    &SERVICE_ACTION_AUTHORIZATIONS,
    &SERVICE_WORK_MCP_RECEIPTS,
    &SERVICES,
    &TOOL_SEARCH_DOCUMENTS,
];

const DESKTOP_MCP_RELAYS: Model = Model {
    table: "desktop_mcp_relays",
    columns: &[
        C::required("id", "uuid"),
        C::required("service_id", "integer"),
        C::required("desktop_digest", "varchar(64)"),
        C::required("service_digest", "varchar(64)"),
        C::optional("last_seen_at", "timestamptz"),
    ],
    constraints: &["PRIMARY KEY (id)", "UNIQUE (service_id)"],
    foreign_keys: &["FOREIGN KEY (service_id) REFERENCES services (id) ON DELETE CASCADE"],
    indexes: &[],
};

const DESKTOP_MCP_REQUESTS: Model = Model {
    table: "desktop_mcp_requests",
    columns: &[
        C::required("id", "uuid"),
        C::required("relay_id", "uuid"),
        C::required("session_key", "uuid"),
        C::required("expires_at", "timestamptz"),
        C::optional("message_ciphertext", "text"),
        C::required("claimed", "boolean"),
        C::optional("response_ciphertext", "text"),
    ],
    constraints: &["PRIMARY KEY (id)"],
    foreign_keys: &["FOREIGN KEY (relay_id) REFERENCES desktop_mcp_relays (id) ON DELETE CASCADE"],
    indexes: &[
        I::new("ix_desktop_mcp_requests_expires_at", &["expires_at"]),
        I::new("ix_desktop_mcp_requests_relay_id", &["relay_id"]),
    ],
};

const RUNTIME_ACTION_PERMISSIONS: Model = Model {
    table: "runtime_action_permissions",
    columns: &[
        C::required("id", "uuid"),
        C::required("agent_id", "integer"),
        C::required("approver_user_id", "integer"),
        C::required("runtime", "varchar(50)"),
        C::required("capability_name", "varchar(255)"),
        C::required("allowed", "boolean").default("'true'"),
        C::required("configuration_fingerprint", "varchar(64)"),
        C::required("policy_version", "integer"),
        C::required("created_at", "timestamptz").default("now()"),
        C::optional("revoked_at", "timestamptz"),
    ],
    constraints: &["PRIMARY KEY (id)"],
    foreign_keys: &[
        "FOREIGN KEY (agent_id) REFERENCES agents (id) ON DELETE RESTRICT",
        "FOREIGN KEY (approver_user_id) REFERENCES users (id) ON DELETE RESTRICT",
    ],
    indexes: &[
        I::new("ix_runtime_action_permissions_agent_id", &["agent_id"]),
        I::sql(
            "uq_runtime_action_permission_scope",
            true,
            "(agent_id, runtime, capability_name) WHERE revoked_at IS NULL",
        ),
    ],
};

const RUNTIME_RUN_GRANTS: Model = Model {
    table: "runtime_run_grants",
    columns: &[
        C::required("id", "uuid"),
        C::required("agent_id", "integer"),
        C::required("token_id", "integer"),
        C::required("credential_hash", "varchar(64)"),
        C::required("actor_key", "varchar(64)").default("''"),
        C::required("context_fingerprint", "varchar(64)").default("''"),
        C::required("runtime", "varchar(50)"),
        C::required("context_key", "varchar(255)"),
        C::required("run_key", "uuid"),
        C::optional("attempt_key", "uuid"),
        C::required("target_ref", "varchar(255)"),
        C::required("target_revision", "varchar(100)"),
        C::required("active", "boolean").default("'true'"),
        C::required("created_at", "timestamptz").default("now()"),
        C::optional("expires_at", "timestamptz"),
    ],
    constraints: &["PRIMARY KEY (id)", "UNIQUE (credential_hash)"],
    foreign_keys: &[
        "FOREIGN KEY (agent_id) REFERENCES agents (id) ON DELETE CASCADE",
        "FOREIGN KEY (token_id) REFERENCES agent_mcp_tokens (id) ON DELETE CASCADE",
    ],
    indexes: &[
        I::new("ix_runtime_run_grants_agent_id", &["agent_id"]),
        I::new("ix_runtime_run_grants_context_key", &["context_key"]),
    ],
};

const SERVICE_ACTION_AUTHORIZATIONS: Model = Model {
    table: "service_action_authorizations",
    columns: &[
        C::required("id", "uuid"),
        C::required("operation_key", "varchar(64)"),
        C::required("agent_id", "integer"),
        C::required("approver_user_id", "integer"),
        C::optional("service_id", "integer"),
        C::optional("connection_id", "integer"),
        C::optional("runtime_grant_id", "uuid"),
        C::optional("runtime_grant_ref", "varchar(36)"),
        C::optional("runtime_permission_id", "uuid"),
        C::required("source", "varchar(8)"),
        C::required("capability_kind", "varchar(8)"),
        C::required("capability_name", "varchar(2000)"),
        C::optional("policy_name", "varchar(2000)"),
        C::required("runtime", "varchar(50)"),
        C::required("context_key", "varchar(255)"),
        C::required("fingerprint", "varchar(64)"),
        C::required("configuration_fingerprint", "varchar(64)"),
        C::optional("remember_configuration_fingerprint", "varchar(64)"),
        C::optional("deferred_payload_fingerprint", "varchar(64)"),
        C::required("dispatch_expected", "boolean").default("'false'"),
        C::optional("dispatch_claimed_at", "timestamptz"),
        C::required("policy_source", "varchar(16)"),
        C::required("mode", "varchar(8)"),
        C::required("status", "varchar(24)").default("'pending'"),
        C::optional("decision_source", "varchar(16)"),
        C::required("policy_version", "integer"),
        C::optional("encrypted_arguments", "text"),
        C::optional("encrypted_receipt", "text"),
        C::required("preview", "text"),
        C::optional("interaction_id", "uuid"),
        C::required("created_at", "timestamptz").default("now()"),
        C::optional("expires_at", "timestamptz"),
        C::optional("decided_at", "timestamptz"),
        C::optional("cancelled_at", "timestamptz"),
        C::optional("cancelled_by_user_id", "integer"),
        C::optional("claimed_at", "timestamptz"),
        C::optional("finished_at", "timestamptz"),
        C::optional("notification_due_at", "timestamptz"),
        C::optional("notification_failed_at", "timestamptz"),
        C::optional("authority_checked_at", "timestamptz"),
        C::optional("wake_due_at", "timestamptz"),
    ],
    constraints: &[
        "CONSTRAINT ck_action_authorization_source CHECK (source IN ('mcp','runtime','domain'))",
        "CONSTRAINT ck_action_authorization_status CHECK (status IN ('pending','approved','denied','expired','invalidated','executing','completed','failed','outcome_unknown'))",
        "PRIMARY KEY (id)",
        "UNIQUE (operation_key)",
    ],
    foreign_keys: &[
        "FOREIGN KEY (agent_id) REFERENCES agents (id) ON DELETE RESTRICT",
        "FOREIGN KEY (approver_user_id) REFERENCES users (id) ON DELETE RESTRICT",
        "FOREIGN KEY (cancelled_by_user_id) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (connection_id) REFERENCES connections (id) ON DELETE SET NULL",
        "FOREIGN KEY (interaction_id) REFERENCES messenger_interactions (id) ON DELETE SET NULL",
        "FOREIGN KEY (runtime_grant_id) REFERENCES runtime_run_grants (id) ON DELETE SET NULL",
        "FOREIGN KEY (runtime_permission_id) REFERENCES runtime_action_permissions (id) ON DELETE RESTRICT",
        "FOREIGN KEY (service_id) REFERENCES services (id) ON DELETE SET NULL",
    ],
    indexes: &[
        I::new(
            "ix_action_authorization_agent_status",
            &["agent_id", "status"],
        ),
        I::sql(
            "ix_action_authorization_pending_review",
            false,
            "(authority_checked_at, created_at, id) WHERE (status)::text = ANY ((ARRAY['pending'::character varying, 'approved'::character varying])::text[])",
        ),
        I::new("ix_service_action_authorizations_agent_id", &["agent_id"]),
        I::new(
            "ix_service_action_authorizations_approver_user_id",
            &["approver_user_id"],
        ),
        I::new(
            "ix_service_action_authorizations_notification_due_at",
            &["notification_due_at"],
        ),
        I::new("ix_service_action_authorizations_status", &["status"]),
        I::new(
            "ix_service_action_authorizations_wake_due_at",
            &["wake_due_at"],
        ),
    ],
};

const SERVICE_WORK_MCP_RECEIPTS: Model = Model {
    table: "service_work_mcp_receipts",
    columns: &[
        C::required("id", "uuid"),
        C::required("work_id", "uuid"),
        C::required("agent_id", "integer"),
        C::required("operation_uuid", "uuid"),
        C::required("tool_name", "text"),
        C::required("acknowledged", "boolean").default("true"),
    ],
    constraints: &["PRIMARY KEY (id)", "UNIQUE (work_id, operation_uuid)"],
    foreign_keys: &[
        "FOREIGN KEY (agent_id) REFERENCES agents (id) ON DELETE CASCADE",
        "FOREIGN KEY (work_id) REFERENCES work (id) ON DELETE CASCADE",
    ],
    indexes: &[I::new(
        "ix_service_work_mcp_receipts_agent_id",
        &["agent_id"],
    )],
};

const SERVICES: Model = Model {
    table: "services",
    columns: &[
        C::required("id", "serial"),
        C::required("code", "varchar(100)"),
        C::required("label", "varchar(255)"),
        C::required("description", "text"),
        C::optional("icon", "jsonb"),
        C::optional("catalog", "jsonb"),
        C::required("capabilities", "jsonb").default("'[]'::jsonb"),
        C::required("can_disable", "boolean").default("'true'"),
        C::optional("mcp_config", "jsonb"),
        C::optional("rest_config", "jsonb"),
        C::optional("file_share_config", "jsonb"),
        C::required("file_indexing_mode", "varchar(20)").default("'excluded'"),
        C::optional("messenger_config", "jsonb"),
        C::optional("mail_config", "jsonb"),
        C::optional("calendar_config", "jsonb"),
        C::optional("carddav_config", "jsonb"),
        C::optional("listener_config", "jsonb"),
        C::required("connection_schema", "jsonb"),
        C::optional("global_params", "jsonb"),
        C::optional("work_config", "jsonb"),
        C::required("conversation_tools", "jsonb").default("'{}'::jsonb"),
        C::required("created_at", "timestamptz").default("now()"),
        C::required("updated_at", "timestamptz").default("now()"),
    ],
    constraints: &[
        "CONSTRAINT ck_services_file_indexing_mode CHECK (file_indexing_mode IN ('excluded', 'known_uris', 'recursive'))",
        "PRIMARY KEY (id)",
    ],
    foreign_keys: &[],
    indexes: &[
        I::unique("ix_services_code", &["code"]),
        I::new("ix_services_id", &["id"]),
    ],
};

const TOOL_SEARCH_DOCUMENTS: Model = Model {
    table: "tool_search_documents",
    columns: &[
        C::required("id", "bigserial"),
        C::required("definition_fingerprint", "varchar(64)"),
        C::required("runtime", "varchar(32)"),
        C::required("name", "varchar(255)"),
        C::required("description", "text").default("''"),
        C::required("parameters_json_schema", "jsonb").default("'{}'::jsonb"),
        C::required("search_text", "text").default("''"),
        C::required("search_vector", "tsvector").generated("GENERATED ALWAYS AS (setweight(to_tsvector('simple'::regconfig, coalesce(name, '')), 'A') || setweight(to_tsvector('simple'::regconfig, coalesce(description, '')), 'B') || setweight(to_tsvector('simple'::regconfig, coalesce(search_text, '')), 'C')) STORED"),
        C::optional("model_key", "varchar(64)"),
        C::optional("model_code", "varchar(100)"),
        C::optional("dimensions", "integer"),
        C::optional("embedding", "public.vector"),
        C::required("first_seen_at", "timestamptz").default("now()"),
        C::required("last_seen_at", "timestamptz").default("now()"),
        C::required("updated_at", "timestamptz").default("now()"),
    ],
    constraints: &[
        "PRIMARY KEY (id)",
        "UNIQUE (definition_fingerprint)",
    ],
    foreign_keys: &[],
    indexes: &[
        I::new("ix_tool_search_documents_last_seen", &["last_seen_at"]),
        I::sql("ix_tool_search_documents_search_vector", false, "USING gin (search_vector)"),
        I::new("ix_tool_search_documents_semantic", &["model_key", "dimensions", "definition_fingerprint"]),
    ],
};
