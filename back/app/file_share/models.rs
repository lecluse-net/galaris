use crate::core::dbadmin::model::{Column as C, Index as I, Model};

pub(super) const MODELS: &[&Model] = &[
    &FILE_CATALOG_ENTRIES,
    &FILE_INDEX_RUNS,
    &FILE_OBSERVATION_REPAIRS,
    &FILE_OPERATION_MEMOS,
    &FILE_OWNERS,
    &FILE_USER_ACCESS,
    &FILE_AGENT_ACCESS,
    &RESOURCE_INDEX_CONTENTS,
    &RESOURCE_INDEX_LINKS,
    &RESOURCE_INDEX_PASSAGES,
    &RESOURCE_INDEX_SOURCES,
];

const FILE_USER_ACCESS: Model = Model {
    table: "file_user_access",
    columns: &[
        C::required("file_id", "uuid"),
        C::required("user_id", "integer"),
        C::required("via_task", "boolean"),
        C::required("via_document", "boolean"),
        C::required("via_chat", "boolean"),
        C::required("in_document", "boolean").default("false"),
        C::required("in_chat", "boolean").default("false"),
        C::required("in_process", "boolean").default("false"),
    ],
    constraints: &["PRIMARY KEY (file_id, user_id)"],
    foreign_keys: &[
        "FOREIGN KEY (file_id) REFERENCES files (id) ON DELETE CASCADE",
        "FOREIGN KEY (user_id) REFERENCES users (id) ON DELETE CASCADE",
    ],
    indexes: &[I::new("ix_file_user_access_reader", &["user_id", "file_id"])],
};

const FILE_AGENT_ACCESS: Model = Model {
    table: "file_agent_access",
    columns: &[
        C::required("file_id", "uuid"),
        C::required("agent_id", "integer"),
        C::required("via_task", "boolean"),
        C::required("via_document", "boolean"),
        C::required("via_chat", "boolean"),
        C::required("in_document", "boolean").default("false"),
        C::required("in_chat", "boolean").default("false"),
        C::required("in_process", "boolean").default("false"),
    ],
    constraints: &["PRIMARY KEY (file_id, agent_id)"],
    foreign_keys: &[
        "FOREIGN KEY (file_id) REFERENCES files (id) ON DELETE CASCADE",
        "FOREIGN KEY (agent_id) REFERENCES agents (id) ON DELETE CASCADE",
    ],
    indexes: &[I::new("ix_file_agent_access_reader", &["agent_id", "file_id"])],
};

const FILE_CATALOG_ENTRIES: Model = Model {
    table: "file_catalog_entries",
    columns: &[
        C::required("id", "uuid"),
        C::required("agent_id", "integer"),
        C::optional("connection_id", "integer"),
        C::required("binding_stamp", "varchar(64)"),
        C::required("runtime", "varchar(32)"),
        C::required("uri", "text"),
        C::required("uri_key", "varchar(64)"),
        C::required("generation", "integer"),
        C::required("descriptor", "jsonb"),
        C::required("notes", "text"),
        C::optional("enrichment_version", "varchar(64)"),
        C::optional("source_version", "varchar(64)"),
        C::optional("enrichment_attempted_at", "timestamptz"),
        C::required("enrichment_text", "text"),
        C::required("present", "boolean"),
        C::required("operation_started_at", "timestamptz"),
        C::required("last_seen_at", "timestamptz"),
        C::optional("checked_at", "timestamptz"),
        C::optional("memory_url_id", "uuid"),
        C::optional("file_sha256", "varchar(64)"),
        C::optional("fingerprint_version", "varchar(64)"),
    ],
    constraints: &[
        "CONSTRAINT uq_file_catalog_binding_uri UNIQUE (connection_id, binding_stamp, runtime, uri_key)",
        "PRIMARY KEY (id)",
    ],
    foreign_keys: &[
        "FOREIGN KEY (agent_id) REFERENCES agents (id)",
        "FOREIGN KEY (connection_id) REFERENCES connections (id) ON DELETE SET NULL",
        "FOREIGN KEY (memory_url_id) REFERENCES memory_urls (id) ON DELETE SET NULL",
    ],
    indexes: &[
        I::new("ix_file_catalog_entries_agent_id", &["agent_id"]),
        I::new("ix_file_catalog_entries_checked_at", &["checked_at"]),
        I::new("ix_file_catalog_entries_connection_id", &["connection_id"]),
        I::new("ix_file_catalog_entries_memory_url_id", &["memory_url_id"]),
        I::sql(
            "ix_file_catalog_tombstone_binding",
            false,
            "(connection_id, binding_stamp, runtime, operation_started_at) WHERE present IS false",
        ),
    ],
};

const FILE_INDEX_RUNS: Model = Model {
    table: "file_index_runs",
    columns: &[
        C::required("id", "uuid"),
        C::required("agent_id", "integer"),
        C::optional("connection_id", "integer"),
        C::required("binding_stamp", "varchar(64)"),
        C::required("runtime", "varchar(32)"),
        C::required("root_uri", "text"),
        C::required("status", "varchar(32)"),
        C::required("frontier", "jsonb"),
        C::required("started_at", "timestamptz"),
        C::required("updated_at", "timestamptz"),
        C::required("next_attempt_at", "timestamptz"),
        C::required("scanned", "integer"),
        C::required("directories", "integer"),
        C::required("attempts", "integer"),
        C::required("max_entries", "integer"),
        C::required("max_depth", "integer"),
        C::optional("error_type", "varchar(100)"),
    ],
    constraints: &[
        "CONSTRAINT ck_file_index_run_budget CHECK (max_entries BETWEEN 1 AND 1000000 AND max_depth BETWEEN 0 AND 64 AND scanned >= 0 AND attempts >= 0)",
        "CONSTRAINT ck_file_index_run_status CHECK (status IN ('queued', 'running', 'retry', 'success', 'partial', 'error', 'excluded', 'cancelled'))",
        "PRIMARY KEY (id)",
    ],
    foreign_keys: &[
        "FOREIGN KEY (agent_id) REFERENCES agents (id)",
        "FOREIGN KEY (connection_id) REFERENCES connections (id) ON DELETE SET NULL",
    ],
    indexes: &[
        I::new("ix_file_index_runs_agent_id", &["agent_id"]),
        I::new("ix_file_index_runs_connection_id", &["connection_id"]),
        I::new("ix_file_index_runs_next_attempt_at", &["next_attempt_at"]),
        I::new("ix_file_index_runs_status", &["status"]),
        I::new("ix_file_index_runs_updated_at", &["updated_at"]),
    ],
};

const FILE_OBSERVATION_REPAIRS: Model = Model {
    table: "file_observation_repairs",
    columns: &[
        C::required("id", "uuid"),
        C::required("agent_id", "integer"),
        C::optional("connection_id", "integer"),
        C::required("binding_stamp", "varchar(64)"),
        C::required("runtime", "varchar(32)"),
        C::required("started_at", "timestamptz"),
        C::required("payload", "jsonb"),
        C::required("status", "varchar(32)"),
        C::required("attempts", "integer"),
        C::required("next_attempt_at", "timestamptz"),
        C::optional("error_type", "varchar(100)"),
    ],
    constraints: &[
        "CONSTRAINT ck_file_observation_repair_status CHECK (status IN ('pending', 'success', 'error', 'excluded'))",
        "PRIMARY KEY (id)",
    ],
    foreign_keys: &[
        "FOREIGN KEY (agent_id) REFERENCES agents (id)",
        "FOREIGN KEY (connection_id) REFERENCES connections (id) ON DELETE SET NULL",
    ],
    indexes: &[
        I::new("ix_file_observation_repairs_agent_id", &["agent_id"]),
        I::new(
            "ix_file_observation_repairs_connection_id",
            &["connection_id"],
        ),
        I::new(
            "ix_file_observation_repairs_next_attempt_at",
            &["next_attempt_at"],
        ),
        I::new("ix_file_observation_repairs_status", &["status"]),
    ],
};

const FILE_OPERATION_MEMOS: Model = Model {
    table: "file_operation_memos",
    columns: &[
        C::required("id", "uuid"),
        C::required("agent_id", "integer"),
        C::required("key", "varchar(64)"),
        C::required("expires_at", "timestamptz"),
        C::required("result", "jsonb"),
    ],
    constraints: &[
        "CONSTRAINT uq_file_operation_memo UNIQUE (agent_id, key)",
        "PRIMARY KEY (id)",
    ],
    foreign_keys: &["FOREIGN KEY (agent_id) REFERENCES agents (id) ON DELETE CASCADE"],
    indexes: &[
        I::new("ix_file_operation_memos_agent_id", &["agent_id"]),
        I::new("ix_file_operation_memos_expires_at", &["expires_at"]),
    ],
};

const FILE_OWNERS: Model = Model {
    table: "file_owners",
    columns: &[
        C::required("id", "uuid"),
        C::required("file_id", "uuid"),
        C::required("agent_id", "integer"),
    ],
    constraints: &["PRIMARY KEY (id)", "UNIQUE (file_id)"],
    foreign_keys: &[
        "FOREIGN KEY (agent_id) REFERENCES agents (id)",
        "FOREIGN KEY (file_id) REFERENCES files (id)",
    ],
    indexes: &[I::new("ix_file_owners_agent_id", &["agent_id"])],
};

const RESOURCE_INDEX_CONTENTS: Model = Model {
    table: "resource_index_contents",
    columns: &[
        C::required("id", "uuid"),
        C::required("analysis_key", "varchar(64)"),
        C::required("content_hash", "varchar(64)"),
        C::required("analysis_version", "integer").default("'1'"),
        C::required("generated_summary", "text"),
        C::required("generated_keywords", "jsonb"),
        C::optional("embedding_model_key", "varchar(64)"),
        C::optional("suggested_topic_id", "uuid"),
        C::optional("document_kind", "varchar(16)"),
        C::required("contact_evidence", "jsonb").default("'[]'"),
        C::optional("order_key", "varchar(64)"),
        C::optional("order_role", "varchar(16)"),
        C::optional("order_evidence", "jsonb"),
    ],
    constraints: &["PRIMARY KEY (id)", "UNIQUE (analysis_key)"],
    foreign_keys: &["FOREIGN KEY (suggested_topic_id) REFERENCES topics (id) ON DELETE SET NULL"],
    indexes: &[I::new(
        "ix_resource_index_contents_order_key",
        &["order_key"],
    )],
};

const RESOURCE_INDEX_LINKS: Model = Model {
    table: "resource_index_links",
    columns: &[
        C::required("id", "uuid"),
        C::required("source_id", "uuid"),
        C::required("target_id", "uuid"),
        C::required("relation", "varchar(40)"),
        C::required("state", "varchar(16)"),
        C::required("evidence", "jsonb"),
    ],
    constraints: &[
        "CONSTRAINT ck_resource_index_link_distinct CHECK (source_id <> target_id)",
        "CONSTRAINT ck_resource_index_link_state CHECK (state IN ('proposed', 'confirmed'))",
        "PRIMARY KEY (id)",
        "UNIQUE (source_id, target_id, relation)",
    ],
    foreign_keys: &[
        "FOREIGN KEY (source_id) REFERENCES resource_index_sources (id) ON DELETE CASCADE",
        "FOREIGN KEY (target_id) REFERENCES resource_index_sources (id) ON DELETE CASCADE",
    ],
    indexes: &[
        I::new("ix_resource_index_links_source_id", &["source_id"]),
        I::new("ix_resource_index_links_target_id", &["target_id"]),
    ],
};

const RESOURCE_INDEX_PASSAGES: Model = Model {
    table: "resource_index_passages",
    columns: &[
        C::required("id", "uuid"),
        C::required("content_id", "uuid"),
        C::required("position", "integer"),
        C::required("locator", "jsonb"),
        C::required("text", "text"),
        C::required("search_vector", "tsvector")
            .generated("GENERATED ALWAYS AS (to_tsvector('simple'::regconfig, text)) STORED"),
        C::required("search_vector_folded", "tsvector")
            .generated(include_str!("search_vector_folded.sql")),
        C::optional("embedding", "public.vector"),
    ],
    constraints: &["PRIMARY KEY (id)", "UNIQUE (content_id, position)"],
    foreign_keys: &[
        "FOREIGN KEY (content_id) REFERENCES resource_index_contents (id) ON DELETE CASCADE",
    ],
    indexes: &[
        I::new("ix_resource_index_passages_content_id", &["content_id"]),
        I::sql(
            "ix_resource_index_passages_search",
            false,
            "USING gin (search_vector)",
        ),
        I::sql(
            "ix_resource_index_passages_search_folded",
            false,
            "USING gin (search_vector_folded)",
        ),
    ],
};

const RESOURCE_INDEX_SOURCES: Model = Model {
    table: "resource_index_sources",
    columns: &[
        C::required("id", "uuid"),
        C::required("source_kind", "varchar(24)"),
        C::required("source_key", "uuid"),
        C::required("uri", "text"),
        C::required("fingerprint", "varchar(64)"),
        C::required("content_id", "uuid"),
        C::optional("topic_id", "uuid"),
    ],
    constraints: &["PRIMARY KEY (id)", "UNIQUE (source_kind, source_key)"],
    foreign_keys: &[
        "FOREIGN KEY (content_id) REFERENCES resource_index_contents (id)",
        "FOREIGN KEY (topic_id) REFERENCES topics (id) ON DELETE SET NULL",
    ],
    indexes: &[
        I::new("ix_resource_index_sources_content_id", &["content_id"]),
        I::new("ix_resource_index_sources_topic_id", &["topic_id"]),
        I::new("ix_resource_index_sources_uri", &["uri"]),
    ],
};
