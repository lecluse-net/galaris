use crate::core::dbadmin::model::{Column as C, Index as I, Model};

pub(super) const MODELS: &[&Model] = &[
    &MEMORY_ASSOCIATIONS,
    &MEMORY_AUTOMATION_JOBS,
    &MEMORY_CANDIDATES,
    &MEMORY_CONTACT_IDENTITIES,
    &MEMORY_CONTACT_ITEMS,
    &MEMORY_CONTEXT_EDGES,
    &MEMORY_CONTEXT_NODES,
    &MEMORY_EMBEDDING_CHUNKS,
    &MEMORY_EMBEDDING_MANIFESTS,
    &MEMORY_FINDINGS,
    &MEMORY_GRAPH_POSITIONS,
    &MEMORY_GRAPH_VIEWS,
    &MEMORY_ITEMS,
    &MEMORY_LINKS,
    &MEMORY_REVISIONS,
    &MEMORY_SOURCES,
    &MEMORY_TOPIC_CONTACT_ITEMS,
    &MEMORY_TOPIC_CONTACT_SCOPES,
    &MEMORY_URLS,
    &MEMORY_USAGES,
];

const MEMORY_ASSOCIATIONS: Model = Model {
    table: "memory_associations",
    columns: &[
        C::required("id", "uuid"),
        C::required("item_a_id", "uuid"),
        C::required("item_b_id", "uuid"),
        C::required("score", "float").default("'0'"),
        C::required("observations", "integer").default("'0'"),
        C::required("last_observed_at", "timestamptz").default("now()"),
    ],
    constraints: &[
        "CONSTRAINT ck_memory_associations_not_self CHECK (item_a_id <> item_b_id)",
        "CONSTRAINT uq_memory_association_pair UNIQUE (item_a_id, item_b_id)",
        "PRIMARY KEY (id)",
    ],
    foreign_keys: &[
        "FOREIGN KEY (item_a_id) REFERENCES memory_items (id) ON DELETE CASCADE",
        "FOREIGN KEY (item_b_id) REFERENCES memory_items (id) ON DELETE CASCADE",
    ],
    indexes: &[
        I::new("ix_memory_associations_item_a_id", &["item_a_id"]),
        I::new("ix_memory_associations_item_b_id", &["item_b_id"]),
    ],
};

const MEMORY_AUTOMATION_JOBS: Model = Model {
    table: "memory_automation_jobs",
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
        "CONSTRAINT ck_memory_automation_jobs_status CHECK (status IN ('pending', 'running', 'success', 'error'))",
        "PRIMARY KEY (id)",
        "UNIQUE (idempotency_key)",
    ],
    foreign_keys: &[],
    indexes: &[
        I::new("ix_memory_automation_jobs_available_at", &["available_at"]),
        I::new("ix_memory_automation_jobs_kind", &["kind"]),
        I::new("ix_memory_automation_jobs_status", &["status"]),
    ],
};

const MEMORY_CANDIDATES: Model = Model {
    table: "memory_candidates",
    columns: &[
        C::required("id", "uuid"),
        C::required("agent_id", "integer"),
        C::required("action", "varchar(20)").default("'create'"),
        C::optional("target_item_id", "uuid"),
        C::required("title", "varchar(500)"),
        C::required("content", "text"),
        C::required("keywords", "jsonb").default("'[]'::jsonb"),
        C::required("source_kind", "varchar(80)"),
        C::required("source_ref", "varchar(1024)"),
        C::required("status", "varchar(20)").default("'pending'"),
        C::required("idempotency_key", "varchar(128)"),
        C::required("metadata", "jsonb").default("'{}'::jsonb"),
        C::optional("reviewed_at", "timestamptz"),
        C::optional("reviewed_by", "integer"),
        C::required("created_at", "timestamptz").default("now()"),
        C::optional("created_by", "integer"),
        C::optional("updated_at", "timestamptz"),
        C::optional("updated_by", "integer"),
        C::optional("deleted_at", "timestamptz"),
        C::optional("deleted_by", "integer"),
    ],
    constraints: &[
        "CONSTRAINT ck_memory_candidates_action CHECK (action IN ('create', 'update', 'link', 'contradict', 'skip'))",
        "CONSTRAINT ck_memory_candidates_status CHECK (status IN ('pending', 'accepted', 'rejected', 'merged'))",
        "PRIMARY KEY (id)",
        "UNIQUE (idempotency_key)",
    ],
    foreign_keys: &[
        "FOREIGN KEY (agent_id) REFERENCES agents (id) ON DELETE CASCADE",
        "FOREIGN KEY (created_by) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (deleted_by) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (reviewed_by) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (target_item_id) REFERENCES memory_items (id) ON DELETE SET NULL",
        "FOREIGN KEY (updated_by) REFERENCES users (id) ON DELETE SET NULL",
    ],
    indexes: &[
        I::new("ix_memory_candidates_action", &["action"]),
        I::new("ix_memory_candidates_agent_id", &["agent_id"]),
        I::new("ix_memory_candidates_source_kind", &["source_kind"]),
        I::new("ix_memory_candidates_status", &["status"]),
        I::new("ix_memory_candidates_target_item_id", &["target_item_id"]),
    ],
};

const MEMORY_CONTACT_IDENTITIES: Model = Model {
    table: "memory_contact_identities",
    columns: &[
        C::required("id", "uuid"),
        C::required("owner_agent_id", "integer"),
        C::required("contact_item_id", "uuid"),
        C::required("identity_kind", "varchar(30)"),
        C::required("namespace", "varchar(512)"),
        C::required("external_id", "varchar(512)"),
        C::required("display_name", "varchar(500)").default("''"),
        C::optional("galaris_user_id", "integer"),
        C::required("created_at", "timestamptz").default("now()"),
        C::required("updated_at", "timestamptz").default("now()"),
    ],
    constraints: &[
        "CONSTRAINT ck_memory_contact_identity_kind CHECK (identity_kind IN ('messenger', 'galaris_user'))",
        "CONSTRAINT ck_memory_contact_identity_shape CHECK ((identity_kind = 'galaris_user' AND namespace = 'galaris' AND galaris_user_id IS NOT NULL) OR (identity_kind = 'messenger' AND galaris_user_id IS NULL))",
        "CONSTRAINT uq_memory_contact_identity_address UNIQUE (owner_agent_id, identity_kind, namespace, external_id)",
        "PRIMARY KEY (id)",
    ],
    foreign_keys: &[
        "FOREIGN KEY (contact_item_id) REFERENCES memory_items (id) ON DELETE CASCADE",
        "FOREIGN KEY (galaris_user_id) REFERENCES users (id) ON DELETE CASCADE",
        "FOREIGN KEY (owner_agent_id) REFERENCES agents (id) ON DELETE CASCADE",
    ],
    indexes: &[
        I::new(
            "ix_memory_contact_identities_contact_item_id",
            &["contact_item_id"],
        ),
        I::new(
            "ix_memory_contact_identities_galaris_user_id",
            &["galaris_user_id"],
        ),
        I::new(
            "ix_memory_contact_identities_identity_kind",
            &["identity_kind"],
        ),
        I::new(
            "ix_memory_contact_identities_owner_agent_id",
            &["owner_agent_id"],
        ),
        I::sql(
            "uq_memory_contact_identity_galaris_user",
            true,
            "(owner_agent_id, galaris_user_id) WHERE galaris_user_id IS NOT NULL",
        ),
    ],
};

const MEMORY_CONTACT_ITEMS: Model = Model {
    table: "memory_contact_items",
    columns: &[
        C::required("id", "uuid"),
        C::required("owner_agent_id", "integer"),
        C::required("contact_item_id", "uuid"),
        C::required("item_id", "uuid"),
        C::required("source_kind", "varchar(80)"),
        C::required("source_ref", "varchar(1024)"),
        C::required("created_at", "timestamptz").default("now()"),
    ],
    constraints: &[
        "CONSTRAINT ck_memory_contact_item_distinct CHECK (contact_item_id <> item_id)",
        "CONSTRAINT uq_memory_contact_item_memory UNIQUE (item_id)",
        "PRIMARY KEY (id)",
    ],
    foreign_keys: &[
        "FOREIGN KEY (contact_item_id) REFERENCES memory_items (id) ON DELETE CASCADE",
        "FOREIGN KEY (item_id) REFERENCES memory_items (id) ON DELETE CASCADE",
        "FOREIGN KEY (owner_agent_id) REFERENCES agents (id) ON DELETE CASCADE",
    ],
    indexes: &[
        I::new(
            "ix_memory_contact_items_contact_item_id",
            &["contact_item_id"],
        ),
        I::new("ix_memory_contact_items_item_id", &["item_id"]),
        I::new(
            "ix_memory_contact_items_owner_agent_id",
            &["owner_agent_id"],
        ),
    ],
};

const MEMORY_CONTEXT_EDGES: Model = Model {
    table: "memory_context_edges",
    columns: &[
        C::required("id", "uuid"),
        C::required("context_node_id", "uuid"),
        C::required("item_id", "uuid"),
        C::required("relation_type", "varchar(80)").default("'contains'"),
        C::required("created_at", "timestamptz").default("now()"),
    ],
    constraints: &[
        "CONSTRAINT uq_memory_context_edge UNIQUE (context_node_id, item_id, relation_type)",
        "PRIMARY KEY (id)",
    ],
    foreign_keys: &[
        "FOREIGN KEY (context_node_id) REFERENCES memory_context_nodes (id) ON DELETE CASCADE",
        "FOREIGN KEY (item_id) REFERENCES memory_items (id) ON DELETE CASCADE",
    ],
    indexes: &[
        I::new(
            "ix_memory_context_edges_context_node_id",
            &["context_node_id"],
        ),
        I::new("ix_memory_context_edges_item_id", &["item_id"]),
    ],
};

const MEMORY_CONTEXT_NODES: Model = Model {
    table: "memory_context_nodes",
    columns: &[
        C::required("id", "uuid"),
        C::required("owner_agent_id", "integer"),
        C::required("context_kind", "varchar(50)"),
        C::required("context_key", "varchar(64)"),
        C::required("title", "varchar(500)"),
        C::required("channel", "varchar(100)").default("''"),
        C::required("metadata", "jsonb").default("'{}'::jsonb"),
        C::required("activity_at", "timestamptz").default("now()"),
        C::required("created_at", "timestamptz").default("now()"),
        C::required("updated_at", "timestamptz").default("now()"),
    ],
    constraints: &[
        "CONSTRAINT ck_memory_context_nodes_kind CHECK (context_kind IN ('conversation'))",
        "CONSTRAINT uq_memory_context_node_key UNIQUE (owner_agent_id, context_kind, context_key)",
        "PRIMARY KEY (id)",
    ],
    foreign_keys: &["FOREIGN KEY (owner_agent_id) REFERENCES agents (id) ON DELETE CASCADE"],
    indexes: &[
        I::new("ix_memory_context_nodes_activity_at", &["activity_at"]),
        I::new("ix_memory_context_nodes_context_kind", &["context_kind"]),
        I::new(
            "ix_memory_context_nodes_owner_agent_id",
            &["owner_agent_id"],
        ),
    ],
};

const MEMORY_EMBEDDING_CHUNKS: Model = Model {
    table: "memory_embedding_chunks",
    columns: &[
        C::required("id", "bigserial"),
        C::required("item_id", "uuid"),
        C::required("source_fingerprint", "varchar(64)"),
        C::required("model_key", "varchar(64)"),
        C::required("model_code", "varchar(100)"),
        C::required("dimensions", "integer"),
        C::required("chunk_index", "integer"),
        C::required("locator", "jsonb").default("'{}'::jsonb"),
        C::required("text", "text"),
        C::required("embedding", "public.vector"),
        C::required("created_at", "timestamptz").default("now()"),
    ],
    constraints: &[
        "CONSTRAINT ck_memory_embedding_chunks_dimensions CHECK (dimensions > 0)",
        "CONSTRAINT ck_memory_embedding_chunks_index CHECK (chunk_index >= 0)",
        "CONSTRAINT uq_memory_embedding_chunk_projection UNIQUE (item_id, source_fingerprint, model_key, chunk_index)",
        "PRIMARY KEY (id)",
    ],
    foreign_keys: &["FOREIGN KEY (item_id) REFERENCES memory_items (id) ON DELETE CASCADE"],
    indexes: &[
        I::new(
            "ix_memory_embedding_chunks_current",
            &["model_key", "dimensions", "source_fingerprint", "item_id"],
        ),
        I::new("ix_memory_embedding_chunks_item_id", &["item_id"]),
    ],
};

const MEMORY_EMBEDDING_MANIFESTS: Model = Model {
    table: "memory_embedding_manifests",
    columns: &[
        C::required("item_id", "uuid"),
        C::required("source_fingerprint", "varchar(64)"),
        C::required("model_key", "varchar(64)"),
        C::required("index_version", "integer"),
        C::required("dimensions", "integer"),
        C::required("chunk_count", "integer"),
        C::required("source_word_count", "integer"),
        C::required("indexed_word_count", "integer"),
        C::required("indexed_at", "timestamptz").default("now()"),
    ],
    constraints: &[
        "CONSTRAINT ck_memory_embedding_manifest_coverage CHECK (indexed_word_count >= 0 AND source_word_count >= indexed_word_count)",
        "CONSTRAINT ck_memory_embedding_manifest_shape CHECK (chunk_count > 0 AND dimensions > 0)",
        "PRIMARY KEY (item_id)",
    ],
    foreign_keys: &["FOREIGN KEY (item_id) REFERENCES memory_items (id) ON DELETE CASCADE"],
    indexes: &[],
};

const MEMORY_FINDINGS: Model = Model {
    table: "memory_findings",
    columns: &[
        C::required("id", "uuid"),
        C::required("kind", "varchar(30)"),
        C::required("primary_item_id", "uuid"),
        C::optional("related_item_id", "uuid"),
        C::required("primary_revision", "integer"),
        C::optional("related_revision", "integer"),
        C::optional("score", "float"),
        C::required("threshold", "float"),
        C::required("proposed_action", "varchar(80)"),
        C::required("status", "varchar(20)").default("'pending'"),
        C::required("fingerprint", "varchar(64)"),
        C::required("details", "jsonb").default("'{}'::jsonb"),
        C::required("detected_at", "timestamptz").default("now()"),
        C::optional("resolved_at", "timestamptz"),
        C::optional("resolved_by", "integer"),
    ],
    constraints: &[
        "CONSTRAINT ck_memory_findings_kind CHECK (kind IN ('duplicate', 'contradiction', 'aging'))",
        "CONSTRAINT ck_memory_findings_pair CHECK ((kind = 'aging' AND related_item_id IS NULL AND related_revision IS NULL) OR (kind IN ('duplicate', 'contradiction') AND related_item_id IS NOT NULL AND related_revision IS NOT NULL))",
        "CONSTRAINT ck_memory_findings_score CHECK (score IS NULL OR (score >= 0 AND score <= 1))",
        "CONSTRAINT ck_memory_findings_status CHECK (status IN ('pending', 'applied', 'dismissed', 'obsolete', 'error'))",
        "CONSTRAINT ck_memory_findings_threshold CHECK (threshold >= 0 AND threshold <= 36500)",
        "PRIMARY KEY (id)",
        "UNIQUE (fingerprint)",
    ],
    foreign_keys: &[
        "FOREIGN KEY (primary_item_id) REFERENCES memory_items (id) ON DELETE CASCADE",
        "FOREIGN KEY (related_item_id) REFERENCES memory_items (id) ON DELETE CASCADE",
        "FOREIGN KEY (resolved_by) REFERENCES users (id) ON DELETE SET NULL",
    ],
    indexes: &[
        I::new("ix_memory_findings_detected_at", &["detected_at"]),
        I::new(
            "ix_memory_findings_item_status",
            &["primary_item_id", "status"],
        ),
        I::new("ix_memory_findings_kind", &["kind"]),
        I::new("ix_memory_findings_primary_item_id", &["primary_item_id"]),
        I::new("ix_memory_findings_related_item_id", &["related_item_id"]),
        I::new(
            "ix_memory_findings_related_status",
            &["related_item_id", "status"],
        ),
        I::new("ix_memory_findings_status", &["status"]),
    ],
};

const MEMORY_GRAPH_POSITIONS: Model = Model {
    table: "memory_graph_positions",
    columns: &[
        C::required("id", "uuid"),
        C::required("view_id", "uuid"),
        C::required("node_key", "uuid"),
        C::required("x", "float"),
        C::required("y", "float"),
        C::optional("z", "float"),
        C::optional("layout_version", "integer"),
    ],
    constraints: &["PRIMARY KEY (id)", "UNIQUE (view_id, node_key)"],
    foreign_keys: &["FOREIGN KEY (view_id) REFERENCES memory_graph_views (id) ON DELETE CASCADE"],
    indexes: &[I::new("ix_memory_graph_positions_view_id", &["view_id"])],
};

const MEMORY_GRAPH_VIEWS: Model = Model {
    table: "memory_graph_views",
    columns: &[
        C::required("id", "uuid"),
        C::required("user_id", "integer"),
        C::required("agent_id", "integer"),
        C::required("context_key", "varchar(64)"),
        C::required("revision", "integer").default("'0'"),
        C::required("preferences", "jsonb").default("'{}'"),
        C::required("updated_at", "timestamptz").default("now()"),
    ],
    constraints: &[
        "PRIMARY KEY (id)",
        "UNIQUE (user_id, agent_id, context_key)",
    ],
    foreign_keys: &[
        "FOREIGN KEY (agent_id) REFERENCES agents (id) ON DELETE CASCADE",
        "FOREIGN KEY (user_id) REFERENCES users (id) ON DELETE CASCADE",
    ],
    indexes: &[
        I::new("ix_memory_graph_views_agent_id", &["agent_id"]),
        I::new("ix_memory_graph_views_user_id", &["user_id"]),
    ],
};

const MEMORY_ITEMS: Model = Model {
    table: "memory_items",
    columns: &[
        C::required("id", "uuid"),
        C::optional("updated_at", "timestamptz"),
        C::required("revision", "integer").default("'1'"),
        C::required("lock_version", "integer").default("'1'"),
        C::optional("owner_agent_id", "integer"),
        C::optional("owner_user_id", "integer"),
        C::optional("topic_id", "uuid"),
        C::required("provider_code", "varchar(80)").default("'native'"),
        C::required("resource_id", "varchar(1024)"),
        C::optional("content", "text"),
        C::required("title", "varchar(500)").default("''"),
        C::required("node_kind", "varchar(30)").default("'memory'"),
        C::required("title_is_projection", "boolean").default("'false'"),
        C::optional("summary_document_revision", "integer"),
        C::required("content_type", "varchar(50)").default("'text'"),
        C::required("media_type", "varchar(255)").default("'text/markdown'"),
        C::optional("content_profile_version", "integer"),
        C::required("keywords", "jsonb").default("'[]'::jsonb"),
        C::required("metadata", "jsonb").default("'{}'::jsonb"),
        C::required("read_only", "boolean").default("'false'"),
        C::required("deletion_protected", "boolean").default("'false'"),
        C::required("source_managed", "boolean").default("'false'"),
        C::optional("managed_source_kind", "varchar(80)"),
        C::optional("managed_source_ref", "varchar(1024)"),
        C::required("content_hash", "varchar(64)"),
        C::optional("file_sha256", "varchar(64)"),
        C::optional("file_media_type", "varchar(255)"),
        C::optional("file_size_bytes", "bigint"),
        C::optional("primary_url", "text"),
        C::required("semantic_fingerprint", "varchar(64)").default("''"),
        C::required("size_bytes", "bigint").default("'0'"),
        C::required("search_text", "text").default("''"),
        C::required("search_vector", "tsvector").generated("GENERATED ALWAYS AS (setweight(to_tsvector('simple'::regconfig, coalesce(title, '')), 'A') || setweight(to_tsvector('simple'::regconfig, coalesce(keywords::text, '')), 'B') || setweight(to_tsvector('simple'::regconfig, coalesce(search_text, '')), 'C')) STORED"),
        C::optional("last_accessed_at", "timestamptz"),
        C::required("search_vector_folded", "tsvector").generated(include_str!("search_vector_folded.sql")),
        C::required("access_count", "integer").default("'0'"),
        C::required("activity_at", "timestamptz").generated("GENERATED ALWAYS AS (GREATEST(COALESCE(last_accessed_at, created_at), COALESCE(updated_at, created_at))) STORED"),
        C::optional("valid_from", "timestamptz"),
        C::optional("temporal", "jsonb"),
        C::optional("valid_until", "timestamptz"),
        C::optional("old_at", "timestamptz"),
        C::optional("old_reason", "varchar(80)"),
        C::required("created_at", "timestamptz").default("now()"),
        C::optional("created_by", "integer"),
        C::optional("updated_by", "integer"),
        C::optional("deleted_at", "timestamptz"),
        C::optional("deleted_by", "integer"),
    ],
    constraints: &[
        "CONSTRAINT ck_memory_items_document CHECK (node_kind != 'document' OR (content_type = 'text' AND source_managed = false))",
        "CONSTRAINT ck_memory_items_exclusive_owner CHECK (owner_agent_id IS NULL OR owner_user_id IS NULL)",
        "CONSTRAINT ck_memory_items_file_catalogue CHECK (node_kind NOT IN ('file', 'directory') OR (source_managed = true AND managed_source_kind = 'file_catalogue' AND owner_agent_id IS NOT NULL AND owner_user_id IS NULL AND deletion_protected = true))",
        "CONSTRAINT ck_memory_items_file_sha256 CHECK (file_sha256 IS NULL OR file_sha256 ~ '^[0-9a-f]{64}$')",
        "CONSTRAINT ck_memory_items_file_size CHECK (file_size_bytes IS NULL OR file_size_bytes >= 0)",
        "CONSTRAINT ck_memory_items_managed_source CHECK ((node_kind IN ('attachment', 'folder') AND source_managed = true AND managed_source_kind = node_kind AND managed_source_ref IS NOT NULL AND read_only = true AND (owner_agent_id IS NOT NULL OR owner_user_id IS NOT NULL)) OR (source_managed = false AND node_kind IN ('memory', 'document') AND managed_source_kind IS NULL AND managed_source_ref IS NULL AND ((node_kind = 'document' AND (owner_agent_id IS NOT NULL OR owner_user_id IS NOT NULL)) OR (node_kind != 'document' AND owner_agent_id IS NOT NULL))) OR (source_managed = true AND managed_source_kind IS NOT NULL AND managed_source_ref IS NOT NULL AND (read_only = true OR (managed_source_kind = 'file_catalogue' AND node_kind IN ('file', 'directory'))) AND owner_user_id IS NULL))",
        "CONSTRAINT ck_memory_items_node_kind CHECK (node_kind IN ('memory', 'document', 'attachment', 'folder', 'file', 'directory'))",
        "CONSTRAINT ck_memory_items_topic_projection CHECK (topic_id IS NULL OR (source_managed = true AND managed_source_kind = 'topic' AND managed_source_ref = 'topic:' || topic_id::text AND owner_agent_id IS NULL AND owner_user_id IS NULL))",
        "CONSTRAINT ck_memory_items_user_owner CHECK (owner_user_id IS NULL OR (node_kind = 'document' AND source_managed = false) OR (node_kind IN ('attachment', 'folder') AND source_managed = true))",
        "CONSTRAINT uq_memory_items_managed_source UNIQUE (managed_source_kind, managed_source_ref)",
        "PRIMARY KEY (id)",
        "UNIQUE (topic_id)",
    ],
    foreign_keys: &[
        "CONSTRAINT fk_memory_items_primary_url FOREIGN KEY (id, primary_url) REFERENCES memory_urls (memory_node_id, url) DEFERRABLE INITIALLY DEFERRED",
        "FOREIGN KEY (created_by) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (deleted_by) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (owner_agent_id) REFERENCES agents (id) ON DELETE RESTRICT",
        "FOREIGN KEY (owner_user_id) REFERENCES users (id) ON DELETE RESTRICT",
        "FOREIGN KEY (topic_id) REFERENCES topics (id) ON DELETE CASCADE",
        "FOREIGN KEY (updated_by) REFERENCES users (id) ON DELETE SET NULL",
    ],
    indexes: &[
        I::new("ix_memory_items_activity", &["activity_at"]),
        I::sql("ix_memory_items_agent_file_sha256", false, "(owner_agent_id, file_sha256) WHERE file_sha256 IS NOT NULL"),
        I::new("ix_memory_items_content_hash", &["content_hash"]),
        I::new("ix_memory_items_content_type", &["content_type"]),
        I::new("ix_memory_items_deletion_protected", &["deletion_protected"]),
        I::new("ix_memory_items_last_accessed_at", &["last_accessed_at"]),
        I::sql("ix_memory_items_native_content", false, "(resource_id) WHERE provider_code = 'native' AND content IS NOT NULL"),
        I::new("ix_memory_items_node_kind", &["node_kind"]),
        I::new("ix_memory_items_old_at", &["old_at"]),
        I::new("ix_memory_items_owner_agent_id", &["owner_agent_id"]),
        I::new("ix_memory_items_owner_hash", &["owner_agent_id", "content_hash"]),
        I::new("ix_memory_items_owner_user_id", &["owner_user_id"]),
        I::new("ix_memory_items_provider_code", &["provider_code"]),
        I::sql("ix_memory_items_search_text_trgm", false, "USING gin (search_text public.gin_trgm_ops)"),
        I::sql("ix_memory_items_search_vector_folded_gin", false, "USING gin (search_vector_folded)"),
        I::sql("ix_memory_items_search_vector_gin", false, "USING gin (search_vector)"),
        I::new("ix_memory_items_semantic_fingerprint", &["semantic_fingerprint"]),
        I::new("ix_memory_items_source_managed", &["source_managed"]),
        I::sql("ix_memory_items_temporal", false, "(id) WHERE temporal IS NOT NULL"),
        I::sql("ix_memory_items_title_trgm", false, "USING gin (title public.gin_trgm_ops)"),
        I::new("ix_memory_items_user_owner_hash", &["owner_user_id", "content_hash"]),
        I::new("ix_memory_items_valid_until", &["valid_until"]),
    ],
};

const MEMORY_LINKS: Model = Model {
    table: "memory_links",
    columns: &[
        C::required("id", "uuid"),
        C::required("source_item_id", "uuid"),
        C::required("target_item_id", "uuid"),
        C::required("relation_type", "varchar(80)"),
        C::required("confidence", "float").default("'1'"),
        C::required("suggested", "boolean").default("'false'"),
        C::optional("created_by_agent_id", "integer"),
        C::optional("projection_key", "varchar(100)"),
        C::optional("projection_version", "integer"),
        C::required("metadata", "jsonb").default("'{}'::jsonb"),
        C::required("created_at", "timestamptz").default("now()"),
        C::optional("created_by", "integer"),
        C::optional("updated_at", "timestamptz"),
        C::optional("updated_by", "integer"),
        C::optional("deleted_at", "timestamptz"),
        C::optional("deleted_by", "integer"),
    ],
    constraints: &[
        "CONSTRAINT ck_memory_links_not_self CHECK (source_item_id <> target_item_id)",
        "CONSTRAINT ck_memory_links_projection_identity CHECK ((projection_key IS NULL AND projection_version IS NULL) OR (projection_key IS NOT NULL AND projection_version > 0))",
        "CONSTRAINT uq_memory_link_edge UNIQUE (source_item_id, target_item_id, relation_type)",
        "PRIMARY KEY (id)",
    ],
    foreign_keys: &[
        "FOREIGN KEY (created_by) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (created_by_agent_id) REFERENCES agents (id) ON DELETE SET NULL",
        "FOREIGN KEY (deleted_by) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (source_item_id) REFERENCES memory_items (id) ON DELETE CASCADE",
        "FOREIGN KEY (target_item_id) REFERENCES memory_items (id) ON DELETE CASCADE",
        "FOREIGN KEY (updated_by) REFERENCES users (id) ON DELETE SET NULL",
    ],
    indexes: &[
        I::new(
            "ix_memory_links_created_by_agent_id",
            &["created_by_agent_id"],
        ),
        I::new("ix_memory_links_projection_key", &["projection_key"]),
        I::new("ix_memory_links_relation_type", &["relation_type"]),
        I::new("ix_memory_links_source_item_id", &["source_item_id"]),
        I::new("ix_memory_links_suggested", &["suggested"]),
        I::new("ix_memory_links_target_item_id", &["target_item_id"]),
    ],
};

const MEMORY_REVISIONS: Model = Model {
    table: "memory_revisions",
    columns: &[
        C::optional("temporal", "jsonb"),
        C::required("id", "uuid"),
        C::required("item_id", "uuid"),
        C::required("revision", "integer"),
        C::optional("work_id", "uuid"),
        C::required("provider_code", "varchar(80)"),
        C::required("resource_id", "varchar(1024)"),
        C::optional("content", "text"),
        C::required("content_hash", "varchar(64)"),
        C::optional("document_content_version", "boolean"),
        C::required("document_append", "boolean").default("'false'"),
        C::required("content_type", "varchar(50)"),
        C::required("media_type", "varchar(255)"),
        C::optional("content_profile_version", "integer"),
        C::optional("filename", "varchar(500)"),
        C::required("title", "varchar(500)"),
        C::required("keywords", "jsonb").default("'[]'::jsonb"),
        C::required("metadata", "jsonb").default("'{}'::jsonb"),
        C::optional("author_agent_id", "integer"),
        C::required("created_at", "timestamptz").default("now()"),
    ],
    constraints: &[
        "CONSTRAINT uq_memory_item_revision UNIQUE (item_id, revision)",
        "PRIMARY KEY (id)",
    ],
    foreign_keys: &[
        "FOREIGN KEY (author_agent_id) REFERENCES agents (id) ON DELETE SET NULL",
        "FOREIGN KEY (item_id) REFERENCES memory_items (id) ON DELETE CASCADE",
        "FOREIGN KEY (work_id) REFERENCES work (id) ON DELETE SET NULL",
    ],
    indexes: &[
        I::new("ix_memory_revisions_author_agent_id", &["author_agent_id"]),
        I::new("ix_memory_revisions_item_id", &["item_id"]),
        I::sql(
            "ix_memory_revisions_native_content",
            false,
            "(resource_id) WHERE provider_code = 'native' AND content IS NOT NULL",
        ),
        I::new("ix_memory_revisions_work_id", &["work_id"]),
    ],
};

const MEMORY_SOURCES: Model = Model {
    table: "memory_sources",
    columns: &[
        C::required("id", "uuid"),
        C::required("item_id", "uuid"),
        C::optional("work_id", "uuid"),
        C::optional("conversation_round_id", "uuid"),
        C::required("source_kind", "varchar(80)"),
        C::required("source_ref", "varchar(1024)"),
        C::required("excerpt", "text").default("''"),
        C::optional("content_hash", "varchar(64)"),
        C::required("metadata", "jsonb").default("'{}'::jsonb"),
        C::required("created_at", "timestamptz").default("now()"),
    ],
    constraints: &[
        "CONSTRAINT uq_memory_item_source UNIQUE (item_id, source_kind, source_ref)",
        "PRIMARY KEY (id)",
    ],
    foreign_keys: &[
        "FOREIGN KEY (conversation_round_id) REFERENCES conversation_rounds (id) ON DELETE CASCADE",
        "FOREIGN KEY (item_id) REFERENCES memory_items (id) ON DELETE CASCADE",
        "FOREIGN KEY (work_id) REFERENCES work (id) ON DELETE CASCADE",
    ],
    indexes: &[
        I::new("ix_memory_sources_content_hash", &["content_hash"]),
        I::new(
            "ix_memory_sources_conversation_round_id",
            &["conversation_round_id"],
        ),
        I::new("ix_memory_sources_item_id", &["item_id"]),
        I::new("ix_memory_sources_source_kind", &["source_kind"]),
        I::new("ix_memory_sources_work_id", &["work_id"]),
    ],
};

const MEMORY_TOPIC_CONTACT_ITEMS: Model = Model {
    table: "memory_topic_contact_items",
    columns: &[
        C::required("id", "uuid"),
        C::required("scope_id", "uuid"),
        C::required("item_id", "uuid"),
        C::required("source_kind", "varchar(80)"),
        C::required("source_ref", "varchar(1024)"),
        C::required("created_at", "timestamptz").default("now()"),
    ],
    constraints: &[
        "CONSTRAINT uq_memory_topic_contact_item UNIQUE (scope_id, item_id)",
        "CONSTRAINT uq_memory_topic_contact_source UNIQUE (item_id, source_kind, source_ref)",
        "PRIMARY KEY (id)",
    ],
    foreign_keys: &[
        "FOREIGN KEY (item_id) REFERENCES memory_items (id) ON DELETE CASCADE",
        "FOREIGN KEY (scope_id) REFERENCES memory_topic_contact_scopes (id) ON DELETE CASCADE",
    ],
    indexes: &[
        I::new("ix_memory_topic_contact_items_item_id", &["item_id"]),
        I::new("ix_memory_topic_contact_items_scope_id", &["scope_id"]),
    ],
};

const MEMORY_TOPIC_CONTACT_SCOPES: Model = Model {
    table: "memory_topic_contact_scopes",
    columns: &[
        C::required("id", "uuid"),
        C::required("owner_agent_id", "integer"),
        C::required("topic_item_id", "uuid"),
        C::required("contact_item_id", "uuid"),
        C::required("created_at", "timestamptz").default("now()"),
    ],
    constraints: &[
        "CONSTRAINT ck_memory_topic_contact_scope_distinct CHECK (topic_item_id <> contact_item_id)",
        "CONSTRAINT uq_memory_topic_contact_scope UNIQUE (owner_agent_id, topic_item_id, contact_item_id)",
        "PRIMARY KEY (id)",
    ],
    foreign_keys: &[
        "FOREIGN KEY (contact_item_id) REFERENCES memory_items (id) ON DELETE CASCADE",
        "FOREIGN KEY (owner_agent_id) REFERENCES agents (id) ON DELETE CASCADE",
        "FOREIGN KEY (topic_item_id) REFERENCES memory_items (id) ON DELETE CASCADE",
    ],
    indexes: &[
        I::new(
            "ix_memory_topic_contact_scopes_contact_item_id",
            &["contact_item_id"],
        ),
        I::new(
            "ix_memory_topic_contact_scopes_owner_agent_id",
            &["owner_agent_id"],
        ),
        I::new(
            "ix_memory_topic_contact_scopes_topic_item_id",
            &["topic_item_id"],
        ),
    ],
};

const MEMORY_URLS: Model = Model {
    table: "memory_urls",
    columns: &[
        C::required("id", "uuid"),
        C::required("memory_node_id", "uuid"),
        C::required("url", "text"),
    ],
    constraints: &[
        "CONSTRAINT ck_memory_urls_nonempty CHECK (length(btrim(url)) > 0)",
        "PRIMARY KEY (id)",
    ],
    foreign_keys: &["FOREIGN KEY (memory_node_id) REFERENCES memory_items (id) ON DELETE CASCADE"],
    indexes: &[
        I::new("ix_memory_urls_memory_node_id", &["memory_node_id"]),
        I::unique("uq_memory_urls_node_url", &["memory_node_id", "url"]),
    ],
};

const MEMORY_USAGES: Model = Model {
    table: "memory_usages",
    columns: &[
        C::required("id", "uuid"),
        C::required("item_id", "uuid"),
        C::required("agent_id", "integer"),
        C::optional("work_id", "uuid"),
        C::required("access_kind", "varchar(40)"),
        C::required("query", "text").default("''"),
        C::optional("rank", "integer"),
        C::optional("score", "float"),
        C::required("created_at", "timestamptz").default("now()"),
    ],
    constraints: &[
        "CONSTRAINT uq_memory_usage_work_item UNIQUE (item_id, agent_id, work_id, access_kind)",
        "PRIMARY KEY (id)",
    ],
    foreign_keys: &[
        "FOREIGN KEY (agent_id) REFERENCES agents (id) ON DELETE CASCADE",
        "FOREIGN KEY (item_id) REFERENCES memory_items (id) ON DELETE CASCADE",
        "FOREIGN KEY (work_id) REFERENCES work (id) ON DELETE SET NULL",
    ],
    indexes: &[
        I::new("ix_memory_usages_access_kind", &["access_kind"]),
        I::new("ix_memory_usages_agent_id", &["agent_id"]),
        I::new("ix_memory_usages_created_at", &["created_at"]),
        I::new("ix_memory_usages_item_id", &["item_id"]),
        I::new("ix_memory_usages_work_id", &["work_id"]),
    ],
};
