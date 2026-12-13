use crate::core::dbadmin::model::{Column as C, Index as I, Model};

pub(super) const MODELS: &[&Model] = &[&AGENT_GROUPS, &TEAM_AUDIT, &TEAM_USERS];

const AGENT_GROUPS: Model = Model {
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

const TEAM_AUDIT: Model = Model {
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

const TEAM_USERS: Model = Model {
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
