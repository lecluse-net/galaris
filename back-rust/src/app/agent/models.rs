use crate::core::dbadmin::model::{Column as C, Index as I, Model};

pub(super) const MODELS: &[&Model] = &[&AGENT_TEAMS, &AGENTS, &TITLES];

const AGENT_TEAMS: Model = Model {
    table: "agent_teams",
    columns: &[
        C::required("id", "serial"),
        C::required("agent_id", "integer"),
        C::required("team_id", "integer"),
    ],
    constraints: &["PRIMARY KEY (id)", "UNIQUE (agent_id, team_id)"],
    foreign_keys: &[
        "FOREIGN KEY (agent_id) REFERENCES agents (id) ON DELETE CASCADE",
        "FOREIGN KEY (team_id) REFERENCES agent_groups (id) ON DELETE CASCADE",
    ],
    indexes: &[
        I::new("ix_agent_teams_agent_id", &["agent_id"]),
        I::new("ix_agent_teams_team_id", &["team_id"]),
    ],
};

const AGENTS: Model = Model {
    table: "agents",
    columns: &[
        C::required("id", "serial"),
        C::required("user_id", "integer"),
        C::required("authorization_version", "integer").default("'0'"),
        C::optional("memory_item_id", "uuid"),
        C::required("title_id", "integer"),
        C::required("first_name", "varchar"),
        C::required("last_name", "varchar"),
        C::optional("personality", "text"),
        C::optional("job_description", "text"),
        C::optional("job_title", "varchar"),
        C::required("agent_driver", "varchar(50)").default("'internal'"),
        C::optional("work_harness_id", "uuid"),
        C::optional("avatar", "bytea"),
        C::optional("profile_id", "integer"),
        C::optional("fallback_profile_id", "integer"),
        C::optional("voice", "varchar(512)"),
        C::required("code", "varchar(50)"),
        C::required("created_at", "timestamptz").default("now()"),
        C::optional("created_by", "integer"),
        C::optional("updated_at", "timestamptz"),
        C::optional("updated_by", "integer"),
        C::optional("deleted_at", "timestamptz"),
        C::optional("deleted_by", "integer"),
    ],
    constraints: &["PRIMARY KEY (id)"],
    foreign_keys: &[
        "CONSTRAINT fk_agents_fallback_profile_id FOREIGN KEY (fallback_profile_id) REFERENCES llm_profiles (id) ON DELETE SET NULL",
        "CONSTRAINT fk_agents_memory_item_id FOREIGN KEY (memory_item_id) REFERENCES memory_items (id) ON DELETE SET NULL",
        "CONSTRAINT fk_agents_profile_id FOREIGN KEY (profile_id) REFERENCES llm_profiles (id) ON DELETE SET NULL",
        "CONSTRAINT fk_agents_work_harness_id FOREIGN KEY (work_harness_id) REFERENCES harnesses (id) ON DELETE SET NULL",
        "CONSTRAINT fk_agents_user_id FOREIGN KEY (user_id) REFERENCES users (id) ON DELETE RESTRICT",
        "FOREIGN KEY (created_by) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (deleted_by) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (title_id) REFERENCES titles (id)",
        "FOREIGN KEY (updated_by) REFERENCES users (id) ON DELETE SET NULL",
    ],
    indexes: &[
        I::unique("ix_agents_code", &["code"]),
        I::new("ix_agents_fallback_profile_id", &["fallback_profile_id"]),
        I::new("ix_agents_id", &["id"]),
        I::unique("ix_agents_memory_item_id", &["memory_item_id"]),
        I::new("ix_agents_profile_id", &["profile_id"]),
        I::new("ix_agents_work_harness_id", &["work_harness_id"]),
        I::new("ix_agents_user_id", &["user_id"]),
    ],
};

const TITLES: Model = Model {
    table: "titles",
    columns: &[
        C::required("id", "serial"),
        C::required("label", "varchar"),
        C::required("gender", "char(1)"),
    ],
    constraints: &["PRIMARY KEY (id)"],
    foreign_keys: &[],
    indexes: &[I::new("ix_titles_id", &["id"])],
};
