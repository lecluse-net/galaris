use crate::core::dbadmin::model::{Column as C, Index as I, Model};

pub(super) const MODELS: &[&Model] = &[
    &CONNECTION_FUNCTION_STATE,
    &CONNECTION_OAUTH,
    &CONNECTION_PARAMS,
    &CONNECTIONS,
    &CONNECTION_RESOURCE_SHARES,
    &SERVICE_FUNCTION_STATE,
];

const CONNECTION_FUNCTION_STATE: Model = Model {
    table: "connection_function_state",
    columns: &[
        C::required("id", "serial"),
        C::required("connection_id", "integer"),
        C::required("function_name", "varchar(2000)"),
        C::required("enabled", "boolean"),
        C::optional("state", "varchar(8)"),
        C::required("capability_kind", "varchar(8)").default("'tool'"),
    ],
    constraints: &[
        "CONSTRAINT ck_connection_capability_kind CHECK (capability_kind IN ('tool', 'resource', 'prompt'))",
        "CONSTRAINT ck_connection_function_state CHECK (state IS NULL OR state IN ('enabled', 'disabled', 'ask'))",
        "CONSTRAINT uq_connection_function UNIQUE (connection_id, capability_kind, function_name)",
        "PRIMARY KEY (id)",
    ],
    foreign_keys: &["FOREIGN KEY (connection_id) REFERENCES connections (id) ON DELETE CASCADE"],
    indexes: &[
        I::new(
            "ix_connection_function_state_connection_id",
            &["connection_id"],
        ),
        I::new("ix_connection_function_state_id", &["id"]),
    ],
};

const CONNECTION_OAUTH: Model = Model {
    table: "connection_oauth",
    columns: &[
        C::required("connection_id", "integer"),
        C::optional("grant", "text"),
        C::optional("calendar_grant", "text"),
        C::optional("pending", "text"),
        C::optional("state_hash", "varchar(64)"),
        C::optional("expires_at", "timestamptz"),
    ],
    constraints: &["PRIMARY KEY (connection_id)", "UNIQUE (state_hash)"],
    foreign_keys: &["FOREIGN KEY (connection_id) REFERENCES connections (id) ON DELETE CASCADE"],
    indexes: &[],
};

const CONNECTION_PARAMS: Model = Model {
    table: "connection_params",
    columns: &[
        C::required("id", "serial"),
        C::required("connection_id", "integer"),
        C::required("param_name", "varchar(100)"),
        C::optional("param_value", "text"),
    ],
    constraints: &[
        "CONSTRAINT uq_connection_param UNIQUE (connection_id, param_name)",
        "PRIMARY KEY (id)",
    ],
    foreign_keys: &["FOREIGN KEY (connection_id) REFERENCES connections (id) ON DELETE CASCADE"],
    indexes: &[
        I::new("idx_conn_param_lookup", &["param_name", "param_value"]),
        I::new("ix_connection_params_connection_id", &["connection_id"]),
        I::new("ix_connection_params_id", &["id"]),
        I::new("ix_connection_params_param_name", &["param_name"]),
    ],
};

const CONNECTIONS: Model = Model {
    table: "connections",
    columns: &[
        C::required("id", "serial"),
        C::required("service_id", "integer"),
        C::optional("agent_id", "integer"),
        C::optional("user_id", "integer"),
        C::required("active", "boolean"),
        C::optional("singleton_key", "integer").default("'0'"),
    ],
    constraints: &[
        "CONSTRAINT ck_connection_singleton_key CHECK (singleton_key IS NULL OR singleton_key = 0)",
        "CONSTRAINT ck_connection_owner CHECK (num_nonnulls(agent_id,user_id) = 1)",
        "CONSTRAINT uq_connection_user_service UNIQUE (service_id, user_id, singleton_key)",
        "CONSTRAINT uq_connection_agent_service UNIQUE (service_id, agent_id, singleton_key)",
        "PRIMARY KEY (id)",
    ],
    foreign_keys: &[
        "FOREIGN KEY (user_id) REFERENCES users (id) ON DELETE RESTRICT",
        "FOREIGN KEY (agent_id) REFERENCES agents (id)",
        "FOREIGN KEY (service_id) REFERENCES services (id)",
    ],
    indexes: &[
        I::new("ix_connections_user_id", &["user_id"]),
        I::new("ix_connections_agent_id", &["agent_id"]),
        I::new("ix_connections_id", &["id"]),
        I::new("ix_connections_service_id", &["service_id"]),
    ],
};

const SERVICE_FUNCTION_STATE: Model = Model {
    table: "service_function_state",
    columns: &[
        C::required("id", "serial"),
        C::required("service_id", "integer"),
        C::required("function_name", "varchar(2000)"),
        C::required("enabled", "boolean"),
        C::optional("state", "varchar(8)"),
        C::required("capability_kind", "varchar(8)").default("'tool'"),
    ],
    constraints: &[
        "CONSTRAINT ck_service_capability_kind CHECK (capability_kind IN ('tool', 'resource', 'prompt'))",
        "CONSTRAINT ck_service_function_state CHECK (state IS NULL OR state IN ('enabled', 'disabled', 'ask'))",
        "CONSTRAINT uq_service_function UNIQUE (service_id, capability_kind, function_name)",
        "PRIMARY KEY (id)",
    ],
    foreign_keys: &["FOREIGN KEY (service_id) REFERENCES services (id) ON DELETE CASCADE"],
    indexes: &[
        I::new("ix_service_function_state_id", &["id"]),
        I::new("ix_service_function_state_service_id", &["service_id"]),
    ],
};

// A binding identifies one resource, never the account credentials. Permissions
// and effective recipients are maintained exclusively by app.share.
const CONNECTION_RESOURCE_SHARES: Model = Model {
    table: "connection_resource_shares",
    columns: &[
        C::required("share_id", "uuid"),
        C::required("connection_id", "integer"),
        C::required("resource_kind", "varchar(30)"),
        C::required("locator", "text"),
    ],
    constraints: &[
        "PRIMARY KEY (share_id)",
        "UNIQUE (connection_id, resource_kind, locator)",
        "CONSTRAINT ck_connection_resource_kind CHECK (resource_kind IN ('mail_folder','mail_message','file_folder','file','address_book','contact','calendar','calendar_event'))",
        "CONSTRAINT ck_connection_resource_locator CHECK (octet_length(locator) BETWEEN 1 AND 1800)",
    ],
    foreign_keys: &[
        "FOREIGN KEY (connection_id) REFERENCES connections (id) ON DELETE RESTRICT",
        "FOREIGN KEY (share_id,resource_kind) REFERENCES share_configs (id,resource_kind) ON DELETE CASCADE",
    ],
    indexes: &[],
};
