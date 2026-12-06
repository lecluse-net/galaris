use crate::core::dbadmin::model::{Column as C, Index as I, Model};

pub(super) const MODELS: &[&Model] = &[
    &CODE_CONVERSATION_LINKS,
    &CODE_DISPLAY_REQUESTS,
    &CODE_GRANTS,
    &CODE_SESSIONS,
    &CODE_WORKSPACES,
];

const CODE_CONVERSATION_LINKS: Model = Model {
    table: "code_conversation_links",
    columns: &[
        C::required("id", "uuid"),
        C::required("workspace_id", "uuid"),
        C::required("room_id", "uuid"),
        C::optional("task_id", "uuid"),
        C::required("requested_at", "timestamptz").default("now()"),
    ],
    constraints: &["PRIMARY KEY (id)", "UNIQUE (workspace_id, room_id)"],
    foreign_keys: &[
        "FOREIGN KEY (room_id) REFERENCES messenger_rooms (id) ON DELETE CASCADE",
        "FOREIGN KEY (task_id) REFERENCES tasks (id) ON DELETE SET NULL",
        "FOREIGN KEY (workspace_id) REFERENCES code_workspaces (id) ON DELETE CASCADE",
    ],
    indexes: &[
        I::new("ix_code_conversation_links_room_id", &["room_id"]),
        I::new("ix_code_conversation_links_task_id", &["task_id"]),
        I::new("ix_code_conversation_links_workspace_id", &["workspace_id"]),
    ],
};

const CODE_DISPLAY_REQUESTS: Model = Model {
    table: "code_display_requests",
    columns: &[
        C::required("id", "serial"),
        C::required("workspace_id", "uuid"),
        C::required("room_id", "uuid"),
        C::optional("task_id", "uuid"),
        C::optional("file", "varchar(1024)"),
        C::required("view", "varchar(10)"),
        C::required("requested_at", "timestamptz").default("now()"),
    ],
    constraints: &["PRIMARY KEY (id)"],
    foreign_keys: &[
        "FOREIGN KEY (room_id) REFERENCES messenger_rooms (id) ON DELETE CASCADE",
        "FOREIGN KEY (task_id) REFERENCES tasks (id) ON DELETE SET NULL",
        "FOREIGN KEY (workspace_id) REFERENCES code_workspaces (id) ON DELETE CASCADE",
    ],
    indexes: &[
        I::new("ix_code_display_requests_room_id", &["room_id"]),
        I::new("ix_code_display_requests_workspace_id", &["workspace_id"]),
    ],
};

const CODE_GRANTS: Model = Model {
    table: "code_grants",
    columns: &[
        C::required("id", "uuid"),
        C::required("workspace_id", "uuid"),
        C::optional("user_id", "integer"),
        C::optional("agent_id", "integer"),
        C::required("mode", "varchar(10)"),
    ],
    constraints: &[
        "CONSTRAINT ck_code_grant_mode CHECK (mode IN ('read', 'edit'))",
        "CONSTRAINT ck_code_grant_subject CHECK ((user_id IS NULL) <> (agent_id IS NULL))",
        "PRIMARY KEY (id)",
        "UNIQUE (workspace_id, agent_id)",
        "UNIQUE (workspace_id, user_id)",
    ],
    foreign_keys: &[
        "FOREIGN KEY (agent_id) REFERENCES agents (id) ON DELETE CASCADE",
        "FOREIGN KEY (user_id) REFERENCES users (id) ON DELETE CASCADE",
        "FOREIGN KEY (workspace_id) REFERENCES code_workspaces (id) ON DELETE CASCADE",
    ],
    indexes: &[
        I::new("ix_code_grants_agent_id", &["agent_id"]),
        I::new("ix_code_grants_user_id", &["user_id"]),
        I::new("ix_code_grants_workspace_id", &["workspace_id"]),
    ],
};

const CODE_SESSIONS: Model = Model {
    table: "code_sessions",
    columns: &[
        C::required("id", "uuid"),
        C::required("workspace_id", "uuid"),
        C::required("user_id", "integer"),
        C::optional("role_id", "integer"),
        C::required("role_bound", "boolean"),
        C::required("session_family", "varchar(36)"),
        C::required("auth_version", "integer"),
        C::required("mode", "varchar(10)"),
        C::required("state", "varchar(10)"),
        C::optional("ticket_digest", "varchar(64)"),
        C::optional("ticket_expires_at", "timestamptz"),
        C::optional("cookie_digest", "varchar(64)"),
        C::required("expires_at", "timestamptz"),
        C::optional("reconciled_at", "timestamptz"),
        C::required("created_at", "timestamptz").default("now()"),
    ],
    constraints: &[
        "CONSTRAINT ck_code_session_mode CHECK (mode IN ('read', 'edit'))",
        "CONSTRAINT ck_code_session_state CHECK (state IN ('opening', 'ready', 'closing', 'closed', 'failed'))",
        "PRIMARY KEY (id)",
    ],
    foreign_keys: &[
        "FOREIGN KEY (role_id) REFERENCES roles (id) ON DELETE SET NULL",
        "FOREIGN KEY (user_id) REFERENCES users (id) ON DELETE CASCADE",
        "FOREIGN KEY (workspace_id) REFERENCES code_workspaces (id) ON DELETE CASCADE",
    ],
    indexes: &[
        I::new("ix_code_sessions_expires_at", &["expires_at"]),
        I::new("ix_code_sessions_reconciled_at", &["reconciled_at"]),
        I::new("ix_code_sessions_user_id", &["user_id"]),
        I::new("ix_code_sessions_workspace_id", &["workspace_id"]),
        I::sql(
            "uq_code_active_session",
            true,
            "(workspace_id, user_id, mode, session_family) WHERE (state)::text = ANY ((ARRAY['opening'::character varying, 'ready'::character varying])::text[])",
        ),
    ],
};

const CODE_WORKSPACES: Model = Model {
    table: "code_workspaces",
    columns: &[
        C::required("id", "uuid"),
        C::required("connection_id", "integer"),
        C::required("agent_id", "integer"),
        C::required("owner_user_id", "integer"),
        C::required("label", "varchar(200)"),
        C::required("root", "text"),
        C::required("home", "text"),
        C::required("git_paths", "jsonb"),
        C::required("generation", "varchar(64)"),
        C::required("connection_fingerprint", "varchar(64)"),
        C::optional("branch", "varchar(300)"),
        C::optional("head", "varchar(64)"),
        C::required("created_at", "timestamptz").default("now()"),
    ],
    constraints: &[
        "PRIMARY KEY (id)",
        "UNIQUE (connection_id, root, generation)",
    ],
    foreign_keys: &[
        "FOREIGN KEY (agent_id) REFERENCES agents (id) ON DELETE CASCADE",
        "FOREIGN KEY (connection_id) REFERENCES connections (id) ON DELETE CASCADE",
        "FOREIGN KEY (owner_user_id) REFERENCES users (id) ON DELETE CASCADE",
    ],
    indexes: &[
        I::new("ix_code_workspaces_agent_id", &["agent_id"]),
        I::new("ix_code_workspaces_connection_id", &["connection_id"]),
        I::new("ix_code_workspaces_owner_user_id", &["owner_user_id"]),
    ],
};
