use crate::core::dbadmin::model::{Column as C, Index as I, Model};

pub(super) const MODELS: &[&Model] = &[
    &AGENT_SKILL_CATEGORIES,
    &AGENT_SKILLS,
    &SKILL_CATEGORIES,
    &SKILL_LEARNING_EVIDENCES,
    &SKILL_OWNERSHIP_RELEASES,
    &SKILLS,
];

const AGENT_SKILL_CATEGORIES: Model = Model {
    table: "agent_skill_categories",
    columns: &[
        C::required("id", "serial"),
        C::required("agent_id", "integer"),
        C::required("category_id", "integer"),
        C::optional("active", "boolean"),
    ],
    constraints: &[
        "CONSTRAINT uq_agent_skill_category UNIQUE (agent_id, category_id)",
        "PRIMARY KEY (id)",
    ],
    foreign_keys: &[
        "FOREIGN KEY (agent_id) REFERENCES agents (id) ON DELETE CASCADE",
        "FOREIGN KEY (category_id) REFERENCES skill_categories (id) ON DELETE CASCADE",
    ],
    indexes: &[
        I::new("ix_agent_skill_categories_agent_id", &["agent_id"]),
        I::new("ix_agent_skill_categories_category_id", &["category_id"]),
        I::new("ix_agent_skill_categories_id", &["id"]),
    ],
};

const AGENT_SKILLS: Model = Model {
    table: "agent_skills",
    columns: &[
        C::required("id", "serial"),
        C::required("agent_id", "integer"),
        C::required("skill_id", "integer"),
        C::optional("active", "boolean"),
    ],
    constraints: &[
        "CONSTRAINT uq_agent_skill UNIQUE (agent_id, skill_id)",
        "PRIMARY KEY (id)",
    ],
    foreign_keys: &[
        "FOREIGN KEY (agent_id) REFERENCES agents (id) ON DELETE CASCADE",
        "FOREIGN KEY (skill_id) REFERENCES skills (id) ON DELETE CASCADE",
    ],
    indexes: &[
        I::new("ix_agent_skills_agent_id", &["agent_id"]),
        I::new("ix_agent_skills_id", &["id"]),
        I::new("ix_agent_skills_skill_id", &["skill_id"]),
    ],
};

const SKILL_CATEGORIES: Model = Model {
    table: "skill_categories",
    columns: &[
        C::required("id", "serial"),
        C::required("label", "varchar(255)"),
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
    indexes: &[
        I::new("ix_skill_categories_id", &["id"]),
        I::unique("ix_skill_categories_label", &["label"]),
    ],
};

const SKILL_LEARNING_EVIDENCES: Model = Model {
    table: "skill_learning_evidences",
    columns: &[
        C::required("id", "uuid"),
        C::required("skill_id", "integer"),
        C::required("source_ref", "varchar(300)"),
        C::required("source_fingerprint", "varchar(64)"),
        C::required("operation", "varchar(20)"),
        C::required("polarity", "varchar(10)"),
        C::required("weight", "float"),
        C::required("confidence", "float"),
        C::required("evidence_refs", "jsonb").default("'[]'"),
        C::required("rationale", "text"),
        C::required("instruction_digest", "varchar(64)"),
        C::required("created_at", "timestamptz").default("now()"),
    ],
    constraints: &[
        "CONSTRAINT ck_skill_learning_evidence_operation CHECK (operation IN ('CREATE', 'REINFORCE', 'REVISE', 'WEAKEN'))",
        "CONSTRAINT ck_skill_learning_evidence_polarity CHECK (polarity IN ('positive', 'negative'))",
        "CONSTRAINT ck_skill_learning_evidence_weight CHECK (weight > 0 AND confidence >= 0 AND confidence <= 1)",
        "CONSTRAINT uq_skill_learning_evidence_source UNIQUE (skill_id, source_fingerprint)",
        "PRIMARY KEY (id)",
    ],
    foreign_keys: &["FOREIGN KEY (skill_id) REFERENCES skills (id) ON DELETE CASCADE"],
    indexes: &[
        I::new("ix_skill_learning_evidences_skill_id", &["skill_id"]),
        I::new("ix_skill_learning_source", &["skill_id", "source_ref"]),
    ],
};

const SKILL_OWNERSHIP_RELEASES: Model = Model {
    table: "skill_ownership_releases",
    columns: &[
        C::required("id", "uuid"),
        C::required("skill_id", "integer"),
        C::optional("actor_agent_id", "integer"),
        C::optional("actor_user_id", "integer"),
        C::required("owner_agent_id", "integer"),
        C::required("direction", "varchar(16)").default("'release'"),
        C::required("source_code", "varchar(100)"),
        C::required("target_code", "varchar(100)"),
        C::optional("requested_code", "varchar(100)"),
        C::required("expected_revision", "integer"),
        C::required("result_revision", "integer"),
    ],
    constraints: &[
        "CONSTRAINT ck_skill_ownership_direction CHECK (direction IN ('release', 'assign'))",
        "CONSTRAINT ck_skill_release_actor CHECK ((actor_agent_id IS NULL) <> (actor_user_id IS NULL))",
        "PRIMARY KEY (id)",
    ],
    foreign_keys: &[
        "FOREIGN KEY (actor_agent_id) REFERENCES agents (id)",
        "FOREIGN KEY (actor_user_id) REFERENCES users (id)",
        "FOREIGN KEY (owner_agent_id) REFERENCES agents (id)",
        "FOREIGN KEY (skill_id) REFERENCES skills (id)",
    ],
    indexes: &[I::new(
        "ix_skill_ownership_releases_skill_id",
        &["skill_id"],
    )],
};

const SKILLS: Model = Model {
    table: "skills",
    columns: &[
        C::required("id", "serial"),
        C::required("code", "varchar(100)"),
        C::required("label", "varchar(255)"),
        C::optional("owner_agent_id", "integer"),
        C::optional("creator_agent_id", "integer"),
        C::required("revision", "integer").default("'1'"),
        C::required("system", "boolean").default("'false'"),
        C::required("enabled", "boolean").default("'true'"),
        C::required("global_enabled", "boolean").default("'false'"),
        C::optional("learning_key", "uuid"),
        C::optional("learning_origin_code", "varchar(100)"),
        C::required("learning_positive_weight", "float").default("'0'"),
        C::required("learning_negative_weight", "float").default("'0'"),
        C::required("learning_evidence_count", "integer").default("'0'"),
        C::required("learning_score", "float").default("'0.5'"),
        C::optional("learning_last_evidence_at", "timestamptz"),
        C::optional("category_id", "integer"),
        C::required("created_at", "timestamptz").default("now()"),
        C::optional("created_by", "integer"),
        C::optional("updated_at", "timestamptz"),
        C::optional("updated_by", "integer"),
        C::optional("deleted_at", "timestamptz"),
        C::optional("deleted_by", "integer"),
    ],
    constraints: &[
        "CONSTRAINT ck_skill_learning_counts CHECK (learning_positive_weight >= 0 AND learning_negative_weight >= 0 AND learning_evidence_count >= 0 AND learning_score BETWEEN 0 AND 1)",
        "CONSTRAINT ck_skill_private_package CHECK (owner_agent_id IS NULL OR (NOT system AND NOT global_enabled AND category_id IS NULL))",
        "CONSTRAINT ck_skill_revision CHECK (revision >= 1)",
        "PRIMARY KEY (id)",
        "UNIQUE (learning_key)",
    ],
    foreign_keys: &[
        "FOREIGN KEY (category_id) REFERENCES skill_categories (id) ON DELETE SET NULL",
        "FOREIGN KEY (created_by) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (creator_agent_id) REFERENCES agents (id)",
        "FOREIGN KEY (deleted_by) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (owner_agent_id) REFERENCES agents (id)",
        "FOREIGN KEY (updated_by) REFERENCES users (id) ON DELETE SET NULL",
    ],
    indexes: &[
        I::new("ix_skills_category_id", &["category_id"]),
        I::new("ix_skills_code", &["code"]),
        I::new("ix_skills_creator_agent_id", &["creator_agent_id"]),
        I::new("ix_skills_id", &["id"]),
        I::new("ix_skills_owner_agent_id", &["owner_agent_id"]),
        I::sql(
            "uq_skill_generic_code",
            true,
            "(code) WHERE owner_agent_id IS NULL",
        ),
        I::sql(
            "uq_skill_personal_code",
            true,
            "(owner_agent_id, code) WHERE owner_agent_id IS NOT NULL",
        ),
    ],
};
