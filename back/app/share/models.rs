use crate::core::dbadmin::model::{Column as C, Index as I, Model};

pub(super) const MODELS: &[&Model] = &[&SHARE_CONFIGS, &SHARE_EFFECTIVE_ACCESS, &SHARE_GRANTS];

const SHARE_CONFIGS: Model = Model {
    table: "share_configs",
    columns: &[
        C::required("id", "uuid"),
        C::required("resource_kind", "varchar(30)"),
        C::required("global_access", "integer").default("'0'"),
        C::required("group_access", "integer").default("'0'"),
        C::required("revision", "integer").default("'1'"),
        C::optional("legacy_acl_hash", "varchar(64)"),
        C::required("created_at", "timestamptz").default("now()"),
        C::optional("created_by", "integer"),
        C::optional("updated_at", "timestamptz"),
        C::optional("updated_by", "integer"),
        C::optional("deleted_at", "timestamptz"),
        C::optional("deleted_by", "integer"),
    ],
    constraints: &[
        "CONSTRAINT ck_share_configs_access CHECK (global_access IN (0,1,2) AND group_access IN (0,1,2))",
        "CONSTRAINT ck_share_configs_kind CHECK (resource_kind IN ('document','dataset','process','project_task','project','mail_folder','mail_message','file_folder','file','address_book','contact','calendar','calendar_event'))",
        "CONSTRAINT ck_share_configs_revision CHECK (revision > 0)",
        "PRIMARY KEY (id)",
        "UNIQUE (id, resource_kind)",
    ],
    foreign_keys: &[
        "FOREIGN KEY (created_by) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (deleted_by) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (updated_by) REFERENCES users (id) ON DELETE SET NULL",
    ],
    indexes: &[],
};

const SHARE_EFFECTIVE_ACCESS: Model = Model {
    table: "share_effective_access",
    columns: &[
        C::required("id", "serial"),
        C::required("share_id", "uuid"),
        C::optional("agent_id", "integer"),
        C::optional("user_id", "integer"),
        C::required("can_write", "boolean"),
    ],
    constraints: &[
        "CONSTRAINT ck_share_effective_beneficiary CHECK (num_nonnulls(agent_id,user_id) = 1)",
        "PRIMARY KEY (id)",
        "UNIQUE (agent_id, share_id)",
        "UNIQUE (user_id, share_id)",
    ],
    foreign_keys: &[
        "FOREIGN KEY (agent_id) REFERENCES agents (id) ON DELETE CASCADE",
        "FOREIGN KEY (share_id) REFERENCES share_configs (id) ON DELETE CASCADE",
        "FOREIGN KEY (user_id) REFERENCES users (id) ON DELETE CASCADE",
    ],
    indexes: &[I::new("ix_share_effective_access_share_id", &["share_id"])],
};

const SHARE_GRANTS: Model = Model {
    table: "share_grants",
    columns: &[
        C::required("id", "uuid"),
        C::required("share_id", "uuid"),
        C::optional("agent_id", "integer"),
        C::optional("user_id", "integer"),
        C::optional("team_id", "integer"),
        C::required("can_write", "boolean").default("'false'"),
    ],
    constraints: &[
        "CONSTRAINT ck_share_grants_principal CHECK (num_nonnulls(agent_id,user_id,team_id) = 1)",
        "PRIMARY KEY (id)",
        "UNIQUE (share_id, agent_id)",
        "UNIQUE (share_id, team_id)",
        "UNIQUE (share_id, user_id)",
    ],
    foreign_keys: &[
        "FOREIGN KEY (agent_id) REFERENCES agents (id) ON DELETE CASCADE",
        "FOREIGN KEY (share_id) REFERENCES share_configs (id) ON DELETE CASCADE",
        "FOREIGN KEY (team_id) REFERENCES agent_groups (id) ON DELETE CASCADE",
        "FOREIGN KEY (user_id) REFERENCES users (id) ON DELETE CASCADE",
    ],
    indexes: &[
        I::new("ix_share_grants_agent_id", &["agent_id"]),
        I::new("ix_share_grants_share_id", &["share_id"]),
        I::new("ix_share_grants_team_id", &["team_id"]),
        I::new("ix_share_grants_user_id", &["user_id"]),
    ],
};
