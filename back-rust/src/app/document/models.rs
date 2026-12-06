use crate::core::dbadmin::model::{Column as C, Index as I, Model};

pub(super) const MODELS: &[&Model] = &[
    &DATASET_ALIASES,
    &DATASET_APP_CONSENTS,
    &DATASET_APPEARANCES,
    &DATASET_ATTACHMENTS,
    &DATASET_GRANTS,
    &DATASET_REVISIONS,
    &DATASET_SEARCH_CHUNKS,
    &DATASET_SEARCH_INDEXES,
    &DATASET_TAG_ASSIGNMENTS,
    &DATASET_TAGS,
    &DATASET_WRITE_BUDGETS,
    &DATASETS,
    &DOCUMENT_APP_GRANTS,
    &DOCUMENT_APP_WRITE_BUDGETS,
    &DOCUMENT_ATTACHMENTS,
    &DOCUMENT_AUTOMATION_JOBS,
    &DOCUMENT_ICONS,
    &DOCUMENT_LIST_POSITIONS,
    &DOCUMENT_NESTING,
    &DOCUMENT_REVISIONS,
    &DOCUMENT_SHARING_INTENTS,
    &DOCUMENT_SOURCES,
    &DOCUMENT_TAG_ASSIGNMENTS,
    &DOCUMENT_TAG_ICONS,
    &DOCUMENT_TAGS,
    &DOCUMENT_URLS,
    &DOCUMENTS,
];

const DATASET_ALIASES: Model = Model {
    table: "dataset_aliases",
    columns: &[
        C::required("id", "uuid"),
        C::required("legacy_document_id", "uuid"),
        C::required("dataset_id", "uuid"),
        C::required("source_revision", "integer"),
        C::required("source_hash", "varchar(64)"),
        C::required("manifest", "jsonb").default("'{}'"),
        C::required("created_at", "timestamptz").default("now()"),
    ],
    constraints: &[
        "PRIMARY KEY (id)",
        "UNIQUE (dataset_id)",
        "UNIQUE (legacy_document_id)",
    ],
    foreign_keys: &[
        "FOREIGN KEY (dataset_id) REFERENCES documents (id) ON DELETE RESTRICT",
        "FOREIGN KEY (legacy_document_id) REFERENCES documents (id) ON DELETE RESTRICT",
    ],
    indexes: &[],
};

const DATASET_APP_CONSENTS: Model = Model {
    table: "dataset_app_consents",
    columns: &[
        C::required("id", "uuid"),
        C::required("dataset_id", "uuid"),
        C::required("document_id", "uuid"),
        C::required("user_id", "integer"),
        C::required("app_key", "varchar(40)"),
        C::required("alias", "varchar(40)"),
        C::required("document_revision", "integer"),
        C::optional("access", "varchar(5)"),
        C::required("created_at", "timestamptz").default("now()"),
        C::optional("created_by", "integer"),
        C::optional("updated_at", "timestamptz"),
        C::optional("updated_by", "integer"),
        C::optional("deleted_at", "timestamptz"),
        C::optional("deleted_by", "integer"),
    ],
    constraints: &[
        "CHECK (access IS NULL OR access IN ('read','write'))",
        "PRIMARY KEY (id)",
        "UNIQUE (user_id, document_id, app_key, alias)",
    ],
    foreign_keys: &[
        "FOREIGN KEY (created_by) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (dataset_id) REFERENCES documents (id) ON DELETE RESTRICT",
        "FOREIGN KEY (deleted_by) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (document_id) REFERENCES documents (id) ON DELETE RESTRICT",
        "FOREIGN KEY (updated_by) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (user_id) REFERENCES users (id) ON DELETE CASCADE",
    ],
    indexes: &[
        I::new("ix_dataset_app_consents_dataset_id", &["dataset_id"]),
        I::new("ix_dataset_app_consents_document_id", &["document_id"]),
        I::new("ix_dataset_app_consents_user_id", &["user_id"]),
    ],
};

const DATASET_APPEARANCES: Model = Model {
    table: "dataset_appearances",
    columns: &[
        C::required("id", "uuid"),
        C::required("dataset_id", "uuid"),
        C::required("user_id", "integer"),
        C::optional("icon", "text"),
        C::required("position", "integer"),
        C::required("at_root", "boolean").default("'false'"),
    ],
    constraints: &["PRIMARY KEY (id)", "UNIQUE (user_id, dataset_id)"],
    foreign_keys: &[
        "FOREIGN KEY (dataset_id) REFERENCES documents (id) ON DELETE RESTRICT",
        "FOREIGN KEY (user_id) REFERENCES users (id) ON DELETE CASCADE",
    ],
    indexes: &[
        I::new("ix_dataset_appearances_dataset_id", &["dataset_id"]),
        I::new("ix_dataset_appearances_user_id", &["user_id"]),
    ],
};

const DATASET_ATTACHMENTS: Model = Model {
    table: "dataset_attachments",
    columns: &[
        C::required("id", "uuid"),
        C::required("dataset_id", "uuid"),
        C::required("uri", "text"),
        C::required("name", "varchar(512)"),
        C::required("media_type", "varchar(255)"),
        C::optional("size_bytes", "integer"),
        C::optional("sha256", "varchar(64)"),
        C::optional("file_id", "uuid"),
        C::optional("legacy_attachment_id", "uuid"),
        C::required("created_at", "timestamptz").default("now()"),
        C::optional("created_by", "integer"),
        C::optional("updated_at", "timestamptz"),
        C::optional("updated_by", "integer"),
        C::optional("deleted_at", "timestamptz"),
        C::optional("deleted_by", "integer"),
    ],
    constraints: &["PRIMARY KEY (id)", "UNIQUE (legacy_attachment_id)"],
    foreign_keys: &[
        "FOREIGN KEY (created_by) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (dataset_id) REFERENCES documents (id) ON DELETE RESTRICT",
        "FOREIGN KEY (deleted_by) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (file_id) REFERENCES files (id) ON DELETE RESTRICT",
        "FOREIGN KEY (legacy_attachment_id) REFERENCES document_attachments (id) ON DELETE RESTRICT",
        "FOREIGN KEY (updated_by) REFERENCES users (id) ON DELETE SET NULL",
    ],
    indexes: &[
        I::new("ix_dataset_attachments_dataset_id", &["dataset_id"]),
        I::new("ix_dataset_attachments_file_id", &["file_id"]),
    ],
};

const DATASET_GRANTS: Model = Model {
    table: "dataset_grants",
    columns: &[
        C::required("id", "uuid"),
        C::required("dataset_id", "uuid"),
        C::optional("agent_id", "integer"),
        C::optional("user_id", "integer"),
        C::optional("team_id", "integer"),
        C::required("can_write", "boolean").default("'false'"),
    ],
    constraints: &[
        "CHECK (num_nonnulls(agent_id,user_id,team_id) = 1)",
        "PRIMARY KEY (id)",
        "UNIQUE (dataset_id, agent_id)",
        "UNIQUE (dataset_id, team_id)",
        "UNIQUE (dataset_id, user_id)",
    ],
    foreign_keys: &[
        "FOREIGN KEY (agent_id) REFERENCES agents (id) ON DELETE CASCADE",
        "FOREIGN KEY (dataset_id) REFERENCES documents (id) ON DELETE RESTRICT",
        "FOREIGN KEY (team_id) REFERENCES agent_groups (id) ON DELETE CASCADE",
        "FOREIGN KEY (user_id) REFERENCES users (id) ON DELETE CASCADE",
    ],
    indexes: &[
        I::new("ix_dataset_grants_agent_id", &["agent_id"]),
        I::new("ix_dataset_grants_dataset_id", &["dataset_id"]),
        I::new("ix_dataset_grants_team_id", &["team_id"]),
        I::new("ix_dataset_grants_user_id", &["user_id"]),
    ],
};

const DATASET_REVISIONS: Model = Model {
    table: "dataset_revisions",
    columns: &[
        C::required("id", "uuid"),
        C::required("dataset_id", "uuid"),
        C::required("revision", "integer"),
        C::required("content", "text"),
        C::optional("author_agent_id", "integer"),
        C::optional("author_user_id", "integer"),
        C::required("created_at", "timestamptz").default("now()"),
        C::optional("document_source_revision_id", "uuid"),
    ],
    constraints: &[
        "PRIMARY KEY (id)",
        "UNIQUE (dataset_id, revision)",
        "UNIQUE (document_source_revision_id)",
    ],
    foreign_keys: &[
        "FOREIGN KEY (author_agent_id) REFERENCES agents (id) ON DELETE SET NULL",
        "FOREIGN KEY (author_user_id) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (dataset_id) REFERENCES datasets (id) ON DELETE RESTRICT",
        "FOREIGN KEY (document_source_revision_id) REFERENCES document_revisions (id) ON DELETE RESTRICT",
    ],
    indexes: &[I::new("ix_dataset_revisions_dataset_id", &["dataset_id"])],
};

const DATASET_SEARCH_CHUNKS: Model = Model {
    table: "dataset_search_chunks",
    columns: &[
        C::required("id", "uuid"),
        C::required("index_id", "uuid"),
        C::required("chunk_index", "integer"),
        C::required("json_pointer", "text"),
        C::required("text", "text"),
        C::required("embedding", "public.vector"),
    ],
    constraints: &[
        "CHECK (chunk_index >= 0)",
        "PRIMARY KEY (id)",
        "UNIQUE (index_id, chunk_index)",
    ],
    foreign_keys: &[
        "FOREIGN KEY (index_id) REFERENCES dataset_search_indexes (id) ON DELETE CASCADE",
    ],
    indexes: &[I::new("ix_dataset_search_chunks_index_id", &["index_id"])],
};

const DATASET_SEARCH_INDEXES: Model = Model {
    table: "dataset_search_indexes",
    columns: &[
        C::required("id", "uuid"),
        C::required("dataset_id", "uuid"),
        C::required("source_revision", "integer"),
        C::required("source_title", "text"),
        C::required("source_keywords", "jsonb"),
        C::required("source_summary", "text"),
        C::required("model_key", "varchar(64)"),
        C::required("index_version", "integer").default("'1'"),
        C::required("dimensions", "integer"),
        C::required("chunk_count", "integer"),
        C::required("indexed_at", "timestamptz").default("now()"),
    ],
    constraints: &[
        "CHECK (source_revision > 0 AND dimensions > 0 AND chunk_count > 0)",
        "PRIMARY KEY (id)",
        "UNIQUE (dataset_id)",
    ],
    foreign_keys: &["FOREIGN KEY (dataset_id) REFERENCES documents (id) ON DELETE CASCADE"],
    indexes: &[],
};

const DATASET_TAG_ASSIGNMENTS: Model = Model {
    table: "dataset_tag_assignments",
    columns: &[
        C::required("id", "uuid"),
        C::required("dataset_id", "uuid"),
        C::required("tag_id", "uuid"),
        C::required("position", "integer"),
    ],
    constraints: &["PRIMARY KEY (id)", "UNIQUE (dataset_id, tag_id)"],
    foreign_keys: &[
        "FOREIGN KEY (dataset_id) REFERENCES documents (id) ON DELETE RESTRICT",
        "FOREIGN KEY (tag_id) REFERENCES dataset_tags (id) ON DELETE CASCADE",
    ],
    indexes: &[
        I::new("ix_dataset_tag_assignments_dataset_id", &["dataset_id"]),
        I::new("ix_dataset_tag_assignments_tag_id", &["tag_id"]),
    ],
};

const DATASET_TAGS: Model = Model {
    table: "dataset_tags",
    columns: &[
        C::required("id", "uuid"),
        C::required("user_id", "integer"),
        C::optional("parent_id", "uuid"),
        C::required("name", "varchar(100)"),
        C::optional("icon", "text"),
        C::required("position", "integer"),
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
        "FOREIGN KEY (parent_id) REFERENCES dataset_tags (id) ON DELETE RESTRICT",
        "FOREIGN KEY (updated_by) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (user_id) REFERENCES users (id) ON DELETE CASCADE",
    ],
    indexes: &[
        I::new("ix_dataset_tags_parent_id", &["parent_id"]),
        I::new("ix_dataset_tags_user_id", &["user_id"]),
    ],
};

const DATASET_WRITE_BUDGETS: Model = Model {
    table: "dataset_write_budgets",
    columns: &[
        C::required("id", "uuid"),
        C::required("dataset_id", "uuid"),
        C::required("user_id", "integer"),
        C::required("window_start", "timestamptz"),
        C::required("writes", "integer"),
        C::required("bytes_written", "integer"),
    ],
    constraints: &["PRIMARY KEY (id)", "UNIQUE (user_id, dataset_id)"],
    foreign_keys: &[
        "FOREIGN KEY (dataset_id) REFERENCES documents (id) ON DELETE RESTRICT",
        "FOREIGN KEY (user_id) REFERENCES users (id) ON DELETE CASCADE",
    ],
    indexes: &[
        I::new("ix_dataset_write_budgets_dataset_id", &["dataset_id"]),
        I::new("ix_dataset_write_budgets_user_id", &["user_id"]),
    ],
};

const DATASETS: Model = Model {
    table: "datasets",
    columns: &[
        C::required("id", "uuid"),
        C::optional("topic_id", "uuid"),
        C::optional("owner_agent_id", "integer"),
        C::optional("owner_user_id", "integer"),
        C::required("title", "varchar(500)"),
        C::required("content", "text"),
        C::optional("summary_content", "text"),
        C::required("summary_generated", "boolean").default("'false'"),
        C::required("summary_pending", "boolean").default("'false'"),
        C::optional("summary_source_text", "text"),
        C::required("revision", "integer").default("'1'"),
        C::required("lock_version", "integer").default("'1'"),
        C::required("global_access", "integer").default("'0'"),
        C::required("group_access", "integer").default("'0'"),
        C::required("read_only", "boolean").default("'false'"),
        C::required("keywords", "jsonb").default("'[]'"),
        C::required("metadata", "jsonb").default("'{}'"),
        C::optional("creation_key", "varchar(255)"),
        C::optional("creation_fingerprint", "varchar(64)"),
        C::required("share_id", "uuid"),
        C::required("share_kind", "varchar(30)"),
        C::required("created_at", "timestamptz").default("now()"),
        C::optional("created_by", "integer"),
        C::optional("updated_at", "timestamptz"),
        C::optional("updated_by", "integer"),
        C::optional("deleted_at", "timestamptz"),
        C::optional("deleted_by", "integer"),
    ],
    constraints: &[
        "CONSTRAINT ck_datasets_access_exclusive CHECK (global_access = 0 OR group_access = 0)",
        "CONSTRAINT ck_datasets_access_levels CHECK (global_access IN (0,1,2) AND group_access IN (0,1,2))",
        "CONSTRAINT ck_datasets_owner CHECK (owner_agent_id IS NULL OR owner_user_id IS NULL)",
        "CONSTRAINT ck_datasets_revisions CHECK (revision > 0 AND lock_version > 0)",
        "CONSTRAINT ck_datasets_share_kind CHECK (share_kind = 'dataset')",
        "PRIMARY KEY (id)",
        "UNIQUE (creation_key)",
        "UNIQUE (share_id)",
    ],
    foreign_keys: &[
        "CONSTRAINT fk_datasets_share_kind FOREIGN KEY (share_id, share_kind) REFERENCES share_configs (id, resource_kind) DEFERRABLE INITIALLY DEFERRED",
        "FOREIGN KEY (created_by) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (deleted_by) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (owner_agent_id) REFERENCES agents (id) ON DELETE RESTRICT",
        "FOREIGN KEY (owner_user_id) REFERENCES users (id) ON DELETE RESTRICT",
        "FOREIGN KEY (share_id) REFERENCES share_configs (id) ON DELETE RESTRICT",
        "FOREIGN KEY (topic_id) REFERENCES topics (id) ON DELETE SET NULL",
        "FOREIGN KEY (updated_by) REFERENCES users (id) ON DELETE SET NULL",
    ],
    indexes: &[
        I::new("ix_datasets_owner_agent_id", &["owner_agent_id"]),
        I::new("ix_datasets_owner_user_id", &["owner_user_id"]),
        I::new("ix_datasets_summary_pending", &["summary_pending"]),
        I::new("ix_datasets_topic_id", &["topic_id"]),
    ],
};

const DOCUMENT_APP_GRANTS: Model = Model {
    table: "document_app_grants",
    columns: &[
        C::required("id", "uuid"),
        C::required("user_id", "integer"),
        C::required("document_id", "uuid"),
        C::required("dataset_id", "uuid"),
        C::required("app_key", "varchar(40)"),
        C::required("alias", "varchar(40)"),
        C::required("document_revision", "integer"),
        C::optional("access", "varchar(5)"),
        C::required("created_at", "timestamptz").default("now()"),
        C::optional("created_by", "integer"),
        C::optional("updated_at", "timestamptz"),
        C::optional("updated_by", "integer"),
        C::optional("deleted_at", "timestamptz"),
        C::optional("deleted_by", "integer"),
    ],
    constraints: &[
        "CHECK (access IS NULL OR access IN ('read', 'write'))",
        "PRIMARY KEY (id)",
        "UNIQUE (user_id, document_id, app_key, alias)",
    ],
    foreign_keys: &[
        "FOREIGN KEY (created_by) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (dataset_id) REFERENCES documents (id)",
        "FOREIGN KEY (deleted_by) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (document_id) REFERENCES documents (id)",
        "FOREIGN KEY (updated_by) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (user_id) REFERENCES users (id)",
    ],
    indexes: &[
        I::new("ix_document_app_grants_dataset_id", &["dataset_id"]),
        I::new("ix_document_app_grants_document_id", &["document_id"]),
        I::new("ix_document_app_grants_user_id", &["user_id"]),
    ],
};

const DOCUMENT_APP_WRITE_BUDGETS: Model = Model {
    table: "document_app_write_budgets",
    columns: &[
        C::required("id", "uuid"),
        C::required("user_id", "integer"),
        C::required("dataset_id", "uuid"),
        C::required("window_start", "timestamptz"),
        C::required("writes", "integer"),
        C::required("bytes_written", "integer"),
    ],
    constraints: &["PRIMARY KEY (id)", "UNIQUE (user_id, dataset_id)"],
    foreign_keys: &[
        "FOREIGN KEY (dataset_id) REFERENCES documents (id)",
        "FOREIGN KEY (user_id) REFERENCES users (id)",
    ],
    indexes: &[
        I::new("ix_document_app_write_budgets_dataset_id", &["dataset_id"]),
        I::new("ix_document_app_write_budgets_user_id", &["user_id"]),
    ],
};

const DOCUMENT_ATTACHMENTS: Model = Model {
    table: "document_attachments",
    columns: &[
        C::required("id", "uuid"),
        C::required("document_id", "uuid"),
        C::optional("memory_item_id", "uuid"),
        C::required("active", "boolean").default("'true'"),
    ],
    constraints: &["PRIMARY KEY (id)"],
    foreign_keys: &[
        "FOREIGN KEY (document_id) REFERENCES documents (id)",
        "FOREIGN KEY (memory_item_id) REFERENCES memory_items (id) ON DELETE SET NULL",
    ],
    indexes: &[
        I::new("ix_document_attachments_document_id", &["document_id"]),
        I::new(
            "ix_document_attachments_memory_item_id",
            &["memory_item_id"],
        ),
    ],
};

const DOCUMENT_AUTOMATION_JOBS: Model = Model {
    table: "document_automation_jobs",
    columns: &[
        C::required("id", "uuid"),
        C::required("kind", "varchar(50)"),
        C::required("idempotency_key", "varchar(160)"),
        C::required("payload", "jsonb").default("'{}'::jsonb"),
        C::required("status", "varchar(20)").default("'pending'"),
        C::required("attempts", "integer").default("'0'"),
        C::required("available_at", "timestamptz").default("now()"),
        C::optional("locked_at", "timestamptz"),
        C::optional("last_error", "text"),
        C::required("created_at", "timestamptz").default("now()"),
        C::required("updated_at", "timestamptz").default("now()"),
    ],
    constraints: &[
        "CONSTRAINT ck_document_automation_jobs_status CHECK (status IN ('pending', 'running', 'success', 'error'))",
        "PRIMARY KEY (id)",
        "UNIQUE (idempotency_key)",
    ],
    foreign_keys: &[],
    indexes: &[
        I::new(
            "ix_document_automation_jobs_available_at",
            &["available_at"],
        ),
        I::new("ix_document_automation_jobs_kind", &["kind"]),
        I::new("ix_document_automation_jobs_status", &["status"]),
    ],
};

const DOCUMENT_ICONS: Model = Model {
    table: "document_icons",
    columns: &[
        C::required("id", "uuid"),
        C::required("user_id", "integer"),
        C::required("document_id", "uuid"),
        C::optional("icon", "text"),
    ],
    constraints: &["PRIMARY KEY (id)", "UNIQUE (user_id, document_id)"],
    foreign_keys: &[
        "FOREIGN KEY (document_id) REFERENCES documents (id)",
        "FOREIGN KEY (user_id) REFERENCES users (id)",
    ],
    indexes: &[
        I::new("ix_document_icons_document_id", &["document_id"]),
        I::new("ix_document_icons_user_id", &["user_id"]),
    ],
};

const DOCUMENT_LIST_POSITIONS: Model = Model {
    table: "document_list_positions",
    columns: &[
        C::required("id", "uuid"),
        C::required("user_id", "integer"),
        C::required("document_id", "uuid"),
        C::required("position", "integer").default("'0'"),
        C::required("at_root", "boolean").default("'false'"),
    ],
    constraints: &["PRIMARY KEY (id)", "UNIQUE (user_id, document_id)"],
    foreign_keys: &[
        "FOREIGN KEY (document_id) REFERENCES documents (id)",
        "FOREIGN KEY (user_id) REFERENCES users (id)",
    ],
    indexes: &[
        I::new("ix_document_list_positions_document_id", &["document_id"]),
        I::new("ix_document_list_positions_user_id", &["user_id"]),
    ],
};

const DOCUMENT_NESTING: Model = Model {
    table: "document_nesting",
    columns: &[
        C::required("id", "uuid"),
        C::required("user_id", "integer"),
        C::required("document_id", "uuid"),
        C::required("parent_document_id", "uuid"),
        C::required("position", "integer").default("'0'"),
    ],
    constraints: &[
        "CONSTRAINT ck_document_nesting_not_self CHECK (document_id <> parent_document_id)",
        "PRIMARY KEY (id)",
        "UNIQUE (user_id, document_id)",
    ],
    foreign_keys: &[
        "FOREIGN KEY (document_id) REFERENCES documents (id) ON DELETE CASCADE",
        "FOREIGN KEY (parent_document_id) REFERENCES documents (id) ON DELETE CASCADE",
        "FOREIGN KEY (user_id) REFERENCES users (id)",
    ],
    indexes: &[
        I::new("ix_document_nesting_document_id", &["document_id"]),
        I::new(
            "ix_document_nesting_parent_document_id",
            &["parent_document_id"],
        ),
        I::new("ix_document_nesting_user_id", &["user_id"]),
        I::new(
            "ix_document_nesting_user_parent",
            &["user_id", "parent_document_id"],
        ),
    ],
};

const DOCUMENT_REVISIONS: Model = Model {
    table: "document_revisions",
    columns: &[
        C::optional("temporal", "jsonb"),
        C::required("id", "uuid"),
        C::required("document_id", "uuid"),
        C::required("revision", "integer"),
        C::optional("task_id", "uuid"),
        C::required("provider_code", "varchar(80)"),
        C::required("resource_id", "varchar(1024)"),
        C::optional("content", "text"),
        C::required("content_hash", "varchar(64)"),
        C::optional("document_content_version", "boolean"),
        C::required("document_append", "boolean").default("'false'"),
        C::required("content_type", "varchar(50)"),
        C::required("media_type", "varchar(255)"),
        C::optional("content_profile_version", "integer"),
        C::required("format_version", "integer").default("'1'"),
        C::optional("filename", "varchar(500)"),
        C::required("title", "varchar(500)"),
        C::required("metadata", "jsonb").default("'{}'::jsonb"),
        C::optional("author_agent_id", "integer"),
        C::optional("author_user_id", "integer"),
        C::required("created_at", "timestamptz").default("now()"),
        C::optional("file_id", "uuid"),
        C::required("storage_kind", "varchar(10)").default("'text'"),
        C::optional("document_source_revision_id", "uuid"),
    ],
    constraints: &[
        "CONSTRAINT ck_document_revisions_storage CHECK (storage_kind IN ('text','file') AND ((storage_kind='text' AND file_id IS NULL) OR (storage_kind='file' AND file_id IS NOT NULL AND content IS NULL)))",
        "CONSTRAINT uq_document_revision UNIQUE (document_id, revision)",
        "PRIMARY KEY (id)",
    ],
    foreign_keys: &[
        "FOREIGN KEY (author_agent_id) REFERENCES agents (id) ON DELETE SET NULL",
        "FOREIGN KEY (author_user_id) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (document_id) REFERENCES documents (id) ON DELETE CASCADE",
        "FOREIGN KEY (document_source_revision_id) REFERENCES document_revisions (id) ON DELETE RESTRICT",
        "FOREIGN KEY (file_id) REFERENCES files (id) ON DELETE RESTRICT",
        "FOREIGN KEY (task_id) REFERENCES tasks (id) ON DELETE SET NULL",
    ],
    indexes: &[
        I::new(
            "ix_document_revisions_author_agent_id",
            &["author_agent_id"],
        ),
        I::new("ix_document_revisions_author_user_id", &["author_user_id"]),
        I::new("ix_document_revisions_document_id", &["document_id"]),
        I::new("ix_document_revisions_file_id", &["file_id"]),
        I::sql(
            "ix_document_revisions_native_content",
            false,
            "(resource_id) WHERE provider_code = 'native' AND content IS NOT NULL",
        ),
        I::new("ix_document_revisions_task_id", &["task_id"]),
    ],
};

const DOCUMENT_SHARING_INTENTS: Model = Model {
    table: "document_sharing_intents",
    columns: &[
        C::required("share_id", "uuid"),
        C::required("global_access", "integer").default("'0'"),
        C::required("group_access", "integer").default("'0'"),
        C::required("grants", "jsonb").default("'[]'"),
    ],
    constraints: &[
        "CONSTRAINT ck_document_sharing_intents_access CHECK (global_access IN (0,1,2) AND group_access IN (0,1,2))",
        "PRIMARY KEY (share_id)",
    ],
    foreign_keys: &["FOREIGN KEY (share_id) REFERENCES share_configs (id) ON DELETE CASCADE"],
    indexes: &[],
};

const DOCUMENT_SOURCES: Model = Model {
    table: "document_sources",
    columns: &[
        C::required("id", "uuid"),
        C::required("document_id", "uuid"),
        C::optional("task_id", "uuid"),
        C::optional("conversation_round_id", "uuid"),
        C::required("source_kind", "varchar(80)"),
        C::required("source_ref", "varchar(1024)"),
        C::required("excerpt", "text").default("''"),
        C::optional("content_hash", "varchar(64)"),
        C::required("metadata", "jsonb").default("'{}'::jsonb"),
        C::required("created_at", "timestamptz").default("now()"),
    ],
    constraints: &[
        "CONSTRAINT uq_document_source UNIQUE (document_id, source_kind, source_ref)",
        "PRIMARY KEY (id)",
    ],
    foreign_keys: &[
        "FOREIGN KEY (conversation_round_id) REFERENCES conversation_rounds (id) ON DELETE CASCADE",
        "FOREIGN KEY (document_id) REFERENCES documents (id) ON DELETE CASCADE",
        "FOREIGN KEY (task_id) REFERENCES tasks (id) ON DELETE CASCADE",
    ],
    indexes: &[
        I::new("ix_document_sources_content_hash", &["content_hash"]),
        I::new(
            "ix_document_sources_conversation_round_id",
            &["conversation_round_id"],
        ),
        I::new("ix_document_sources_document_id", &["document_id"]),
        I::new("ix_document_sources_source_kind", &["source_kind"]),
        I::new("ix_document_sources_task_id", &["task_id"]),
    ],
};

const DOCUMENT_TAG_ASSIGNMENTS: Model = Model {
    table: "document_tag_assignments",
    columns: &[
        C::required("id", "uuid"),
        C::required("tag_id", "uuid"),
        C::required("document_id", "uuid"),
        C::required("position", "integer").default("'0'"),
    ],
    constraints: &["PRIMARY KEY (id)", "UNIQUE (tag_id, document_id)"],
    foreign_keys: &[
        "FOREIGN KEY (document_id) REFERENCES documents (id)",
        "FOREIGN KEY (tag_id) REFERENCES document_tags (id)",
    ],
    indexes: &[
        I::new("ix_document_tag_assignments_document_id", &["document_id"]),
        I::new("ix_document_tag_assignments_tag_id", &["tag_id"]),
    ],
};

const DOCUMENT_TAG_ICONS: Model = Model {
    table: "document_tag_icons",
    columns: &[
        C::required("id", "uuid"),
        C::required("user_id", "integer"),
        C::required("name", "varchar(100)"),
        C::required("data", "text"),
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
        "FOREIGN KEY (user_id) REFERENCES users (id)",
    ],
    indexes: &[I::new("ix_document_tag_icons_user_id", &["user_id"])],
};

const DOCUMENT_TAGS: Model = Model {
    table: "document_tags",
    columns: &[
        C::required("id", "uuid"),
        C::required("user_id", "integer"),
        C::optional("parent_id", "uuid"),
        C::required("name", "varchar(100)"),
        C::optional("icon", "text"),
        C::required("position", "integer").default("'0'"),
        C::required("lock_version", "integer").default("'1'"),
        C::optional("memory_item_id", "uuid"),
        C::required("share_id", "uuid"),
        C::required("share_kind", "varchar(30)"),
        C::required("created_at", "timestamptz").default("now()"),
        C::optional("created_by", "integer"),
        C::optional("updated_at", "timestamptz"),
        C::optional("updated_by", "integer"),
        C::optional("deleted_at", "timestamptz"),
        C::optional("deleted_by", "integer"),
    ],
    constraints: &[
        "CONSTRAINT ck_document_tags_share_kind CHECK (share_kind = 'document')",
        "PRIMARY KEY (id)",
        "UNIQUE (memory_item_id)",
        "UNIQUE (share_id)",
    ],
    foreign_keys: &[
        "CONSTRAINT fk_document_tags_share_kind FOREIGN KEY (share_id, share_kind) REFERENCES share_configs (id, resource_kind) DEFERRABLE INITIALLY DEFERRED",
        "FOREIGN KEY (created_by) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (deleted_by) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (memory_item_id) REFERENCES memory_items (id) ON DELETE SET NULL",
        "FOREIGN KEY (parent_id) REFERENCES document_tags (id)",
        "FOREIGN KEY (share_id) REFERENCES share_configs (id) ON DELETE RESTRICT",
        "FOREIGN KEY (updated_by) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (user_id) REFERENCES users (id)",
    ],
    indexes: &[
        I::new("ix_document_tags_parent_id", &["parent_id"]),
        I::new("ix_document_tags_user_id", &["user_id"]),
    ],
};

const DOCUMENT_URLS: Model = Model {
    table: "document_urls",
    columns: &[
        C::required("id", "uuid"),
        C::required("document_id", "uuid"),
        C::required("url", "text"),
    ],
    constraints: &[
        "CONSTRAINT ck_document_urls_nonempty CHECK (length(btrim(url)) > 0)",
        "PRIMARY KEY (id)",
        "UNIQUE (document_id, url)",
    ],
    foreign_keys: &["FOREIGN KEY (document_id) REFERENCES documents (id) ON DELETE CASCADE"],
    indexes: &[I::new("ix_document_urls_document_id", &["document_id"])],
};

const DOCUMENTS: Model = Model {
    table: "documents",
    columns: &[
        C::required("id", "uuid"),
        C::optional("topic_id", "uuid"),
        C::required("title", "varchar(500)"),
        C::required("provider_code", "varchar(80)"),
        C::required("resource_id", "varchar(1024)"),
        C::optional("content", "text"),
        C::optional("file_id", "uuid"),
        C::required("storage_kind", "varchar(10)").default("'text'"),
        C::optional("creation_key", "varchar(255)"),
        C::optional("creation_fingerprint", "varchar(64)"),
        C::required("revision", "integer").default("'1'"),
        C::required("document_format", "varchar(80)").default("'text'"),
        C::required("content_type", "varchar(50)").default("'text'"),
        C::required("media_type", "varchar(255)").default("'text/html'"),
        C::optional("content_profile_version", "integer"),
        C::required("format_version", "integer").default("'1'"),
        C::optional("filename", "varchar(500)"),
        C::optional("thumbnail_id", "uuid"),
        C::required("content_hash", "varchar(64)"),
        C::required("size_bytes", "bigint").default("'0'"),
        C::required("visibility", "varchar(20)").default("'private'"),
        C::required("read_only", "boolean").default("'false'"),
        C::optional("owner_agent_id", "integer"),
        C::optional("owner_user_id", "integer"),
        C::required("lock_version", "integer").default("'1'"),
        C::required("keywords", "jsonb").default("'[]'"),
        C::required("metadata", "jsonb").default("'{}'"),
        C::required("deletion_protected", "boolean").default("'false'"),
        C::optional("valid_from", "timestamptz"),
        C::optional("valid_until", "timestamptz"),
        C::optional("temporal", "jsonb"),
        C::optional("last_accessed_at", "timestamptz"),
        C::required("access_count", "integer").default("'0'"),
        C::required("search_text", "text").default("''"),
        C::required("search_vector", "tsvector").generated("GENERATED ALWAYS AS (setweight(to_tsvector('simple'::regconfig, coalesce(title, '')), 'A') || setweight(to_tsvector('simple'::regconfig, coalesce(keywords::text, '')), 'B') || setweight(to_tsvector('simple'::regconfig, coalesce(search_text, '')), 'C')) STORED"),
        C::required("summary_provider_code", "varchar(80)").default("'native'"),
        C::required("summary_resource_id", "varchar(1024)").default("''"),
        C::optional("summary_content", "text").default("''"),
        C::required("summary_media_type", "varchar(50)").default("'text/html'"),
        C::required("summary_content_hash", "varchar(64)").default("'e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855'"),
        C::required("summary_size_bytes", "bigint").default("'0'"),
        C::required("summary_generated", "boolean").default("'false'"),
        C::required("summary_pending", "boolean").default("'false'"),
        C::optional("summary_source_text", "text"),
        C::required("share_id", "uuid"),
        C::required("share_kind", "varchar(30)"),
        C::required("created_at", "timestamptz").default("now()"),
        C::optional("created_by", "integer"),
        C::optional("updated_at", "timestamptz"),
        C::optional("updated_by", "integer"),
        C::optional("deleted_at", "timestamptz"),
        C::optional("deleted_by", "integer"),
    ],
    constraints: &[
        "CONSTRAINT ck_documents_content_type CHECK ((document_format IN ('data', 'dataset') AND content_type='text' AND media_type='application/json' AND content_profile_version IS NULL) OR (document_format='process' AND content_type='text' AND media_type='application/bpmn+xml' AND content_profile_version IS NULL) OR document_format NOT IN ('data','dataset','process'))",
        "CONSTRAINT ck_documents_format CHECK (length(document_format) BETWEEN 1 AND 80)",
        "CONSTRAINT ck_documents_share_kind CHECK (share_kind = 'document')",
        "CONSTRAINT ck_documents_storage CHECK (storage_kind IN ('text','file') AND ((storage_kind='text' AND file_id IS NULL) OR (storage_kind='file' AND file_id IS NOT NULL AND content IS NULL)))",
        "CONSTRAINT ck_documents_text CHECK (content_type IN ('text', 'binary'))",
        "CONSTRAINT ck_documents_visibility CHECK (visibility IN ('private', 'shared'))",
        "PRIMARY KEY (id)",
        "UNIQUE (creation_key)",
        "UNIQUE (share_id)",
    ],
    foreign_keys: &[
        "CONSTRAINT fk_documents_share_kind FOREIGN KEY (share_id, share_kind) REFERENCES share_configs (id, resource_kind) DEFERRABLE INITIALLY DEFERRED",
        "FOREIGN KEY (created_by) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (deleted_by) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (file_id) REFERENCES files (id) ON DELETE RESTRICT",
        "FOREIGN KEY (owner_agent_id) REFERENCES agents (id) ON DELETE RESTRICT",
        "FOREIGN KEY (owner_user_id) REFERENCES users (id) ON DELETE RESTRICT",
        "FOREIGN KEY (share_id) REFERENCES share_configs (id) ON DELETE RESTRICT",
        "FOREIGN KEY (topic_id) REFERENCES topics (id) ON DELETE SET NULL",
        "FOREIGN KEY (updated_by) REFERENCES users (id) ON DELETE SET NULL",
    ],
    indexes: &[
        I::new("ix_documents_file_id", &["file_id"]),
        I::sql("ix_documents_native_content", false, "(resource_id) WHERE provider_code = 'native' AND content IS NOT NULL"),
        I::new("ix_documents_owner_agent_id", &["owner_agent_id"]),
        I::new("ix_documents_owner_user_id", &["owner_user_id"]),
        I::sql("ix_documents_search_vector_gin", false, "USING gin (search_vector)"),
        I::new("ix_documents_summary_pending", &["summary_pending"]),
        I::new("ix_documents_topic_id", &["topic_id"]),
    ],
};
