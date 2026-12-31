use crate::core::dbadmin::model::{Column as C, Index as I, Model};

pub const USER: Model = Model {
    table: "users",
    columns: &[
        C::required("id", "serial"),
        C::required("email", "varchar"),
        C::optional("display_name", "varchar(100)"),
        C::required("hashed_password", "varchar"),
        C::required("auth_version", "integer").default("0"),
        C::required("is_active", "boolean"),
        C::required("invitation_pending", "boolean").default("false"),
        C::optional("invitation_digest", "varchar(64)"),
        C::optional("invitation_expires_at", "timestamptz"),
        C::optional("language", "varchar(5)"),
        C::required("document_open_mode", "varchar(16)").default("'split'"),
        C::required("document_library_mode", "varchar(16)").default("'folders'"),
        C::optional("avatar", "bytea"),
        C::optional("avatar_mime_type", "varchar(32)"),
        C::optional("avatar_key", "uuid"),
        C::required("created_at", "timestamptz").default("now()"),
        C::required("failed_login_attempts", "integer").default("0"),
        C::optional("locked_until", "timestamptz"),
        C::optional("totp_secret_encrypted", "varchar"),
        C::required("totp_enabled", "boolean").default("false"),
        C::optional("totp_last_counter", "integer"),
        C::required("recovery_code_hashes", "json").default("'[]'::json"),
    ],
    constraints: &["PRIMARY KEY (id)"],
    foreign_keys: &[],
    indexes: &[
        I::new("ix_users_id", &["id"]),
        I::unique("ix_users_email", &["email"]),
        I::new("ix_users_display_name", &["display_name"]),
        I::unique("ix_users_invitation_digest", &["invitation_digest"]),
        I::unique("ix_users_avatar_key", &["avatar_key"]),
        I::new("ix_users_locked_until", &["locked_until"]),
    ],
};

pub const USER_HELP_DISMISSAL: Model = Model {
    table: "user_help_dismissals",
    columns: &[
        C::required("id", "serial"),
        C::required("user_id", "integer").references("users(id) ON DELETE CASCADE"),
        C::required("help_key", "varchar(100)"),
        C::required("seen_at", "timestamptz").default("now()"),
    ],
    constraints: &["PRIMARY KEY (id)", "UNIQUE (user_id, help_key)"],
    foreign_keys: &[],
    indexes: &[],
};

pub const USER_TOKEN: Model = Model {
    table: "user_tokens",
    columns: &[
        C::required("id", "serial"),
        C::required("user_id", "integer").references("users(id)"),
        C::optional("label", "varchar(100)"),
        C::required("token_encrypted", "varchar"),
        C::required("token_hash", "varchar(64)"),
        C::required("enabled", "boolean"),
        C::required("created_at", "timestamptz").default("now()"),
    ],
    constraints: &["PRIMARY KEY (id)"],
    foreign_keys: &[],
    indexes: &[
        I::new("ix_user_tokens_id", &["id"]),
        I::new("ix_user_tokens_user_id", &["user_id"]),
        I::unique("ix_user_tokens_token_hash", &["token_hash"]),
    ],
};

pub const REFRESH_SESSION: Model = Model {
    table: "user_refresh_sessions",
    columns: &[
        C::required("id", "serial"),
        C::required("user_id", "integer").references("users(id) ON DELETE CASCADE"),
        C::required("family_id", "varchar(36)"),
        C::required("token_hash", "varchar(64)"),
        C::required("expires_at", "timestamptz"),
        C::required("created_at", "timestamptz").default("now()"),
        C::optional("last_used_at", "timestamptz"),
        C::optional("revoked_at", "timestamptz"),
        C::optional("user_agent", "varchar(512)"),
    ],
    constraints: &["PRIMARY KEY (id)"],
    foreign_keys: &[],
    indexes: &[
        I::new("ix_user_refresh_sessions_id", &["id"]),
        I::new("ix_user_refresh_sessions_user_id", &["user_id"]),
        I::new("ix_user_refresh_sessions_family_id", &["family_id"]),
        I::unique("ix_user_refresh_sessions_token_hash", &["token_hash"]),
        I::new("ix_user_refresh_sessions_expires_at", &["expires_at"]),
        I::new("ix_user_refresh_sessions_revoked_at", &["revoked_at"]),
    ],
};

pub const AGENT_GROUPS: Model = Model {
    table: "agent_groups",
    columns: &[
        C::required("id", "serial"),
        C::required("name", "varchar"),
        C::required("order", "integer").default("'0'"),
        C::required("description", "text").default("''"),
        C::optional("manager_user_id", "integer"),
        C::required("created_at", "timestamptz").default("now()"),
        C::optional("created_by", "integer"),
        C::optional("updated_at", "timestamptz"),
        C::optional("updated_by", "integer"),
        C::optional("deleted_at", "timestamptz"),
        C::optional("deleted_by", "integer"),
    ],
    constraints: &["PRIMARY KEY (id)"],
    foreign_keys: &[
        "FOREIGN KEY (created_by) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (deleted_by) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (manager_user_id) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (updated_by) REFERENCES users (id) ON DELETE SET NULL",
    ],
    indexes: &[
        I::new("ix_agent_groups_id", &["id"]),
        I::new("ix_agent_groups_manager_user_id", &["manager_user_id"]),
    ],
};

pub const TEAM_AUDIT: Model = Model {
    table: "team_audit",
    columns: &[
        C::required("id", "serial"),
        C::required("action", "varchar(80)"),
        C::required("details", "jsonb"),
        C::required("created_at", "timestamptz").default("now()"),
        C::optional("created_by", "integer"),
        C::optional("updated_at", "timestamptz"),
        C::optional("updated_by", "integer"),
        C::optional("deleted_at", "timestamptz"),
        C::optional("deleted_by", "integer"),
    ],
    constraints: &["PRIMARY KEY (id)"],
    foreign_keys: &[
        "FOREIGN KEY (created_by) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (deleted_by) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (updated_by) REFERENCES users (id) ON DELETE SET NULL",
    ],
    indexes: &[],
};

pub const TEAM_USERS: Model = Model {
    table: "team_users",
    columns: &[
        C::required("id", "serial"),
        C::required("team_id", "integer"),
        C::required("user_id", "integer"),
    ],
    constraints: &["PRIMARY KEY (id)", "UNIQUE (team_id, user_id)"],
    foreign_keys: &[
        "FOREIGN KEY (team_id) REFERENCES agent_groups (id) ON DELETE CASCADE",
        "FOREIGN KEY (user_id) REFERENCES users (id) ON DELETE CASCADE",
    ],
    indexes: &[
        I::new("ix_team_users_team_id", &["team_id"]),
        I::new("ix_team_users_user_id", &["user_id"]),
    ],
};
