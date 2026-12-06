use crate::core::dbadmin::model::{Column as C, Index as I, Model};

pub(super) const MODELS: &[&Model] = &[
    &PROCESS_DEFINITION_GRANTS,
    &PROCESS_DEFINITION_REVISIONS,
    &PROCESS_DEFINITIONS,
    &PROCESS_MESSAGE_DISPATCHES,
    &PROCESS_NODE_ATTEMPTS,
    &PROCESS_NODE_RUNS,
    &PROCESS_PARALLEL_START_GROUPS,
    &PROCESS_RUN_EVENTS,
    &PROCESS_RUN_FILES,
    &PROCESS_RUNS,
    &PROCESS_SIGNAL_DELIVERIES,
    &PROCESS_SIGNAL_START_DELIVERIES,
    &PROCESS_START_JOBS,
    &PROCESS_VARIABLE_CHANGES,
];

const PROCESS_DEFINITION_GRANTS: Model = Model {
    table: "process_definition_grants",
    columns: &[
        C::required("id", "serial"),
        C::required("process_id", "integer"),
        C::optional("agent_id", "integer"),
        C::optional("user_id", "integer"),
        C::optional("team_id", "integer"),
        C::required("can_write", "boolean").default("'false'"),
    ],
    constraints: &[
        "CONSTRAINT ck_process_definition_grant_principal CHECK (num_nonnulls(agent_id, user_id, team_id) = 1)",
        "PRIMARY KEY (id)",
        "UNIQUE (process_id, agent_id)",
        "UNIQUE (process_id, team_id)",
        "UNIQUE (process_id, user_id)",
    ],
    foreign_keys: &[
        "FOREIGN KEY (agent_id) REFERENCES agents (id) ON DELETE CASCADE",
        "FOREIGN KEY (process_id) REFERENCES process_definitions (id) ON DELETE CASCADE",
        "FOREIGN KEY (team_id) REFERENCES agent_groups (id) ON DELETE CASCADE",
        "FOREIGN KEY (user_id) REFERENCES users (id) ON DELETE CASCADE",
    ],
    indexes: &[
        I::new("ix_process_definition_grants_agent_id", &["agent_id"]),
        I::new("ix_process_definition_grants_process_id", &["process_id"]),
        I::new("ix_process_definition_grants_team_id", &["team_id"]),
        I::new("ix_process_definition_grants_user_id", &["user_id"]),
    ],
};

const PROCESS_DEFINITION_REVISIONS: Model = Model {
    table: "process_definition_revisions",
    columns: &[
        C::required("id", "uuid"),
        C::required("process_id", "integer"),
        C::required("revision", "integer"),
        C::required("bpmn_xml", "text"),
        C::optional("bpmn_sources", "jsonb"),
        C::optional("author_agent_id", "integer"),
        C::required("created_at", "timestamptz").default("now()"),
    ],
    constraints: &["PRIMARY KEY (id)", "UNIQUE (process_id, revision)"],
    foreign_keys: &[
        "FOREIGN KEY (author_agent_id) REFERENCES agents (id) ON DELETE SET NULL",
        "FOREIGN KEY (process_id) REFERENCES process_definitions (id) ON DELETE CASCADE",
    ],
    indexes: &[I::new(
        "ix_process_definition_revisions_process_id",
        &["process_id"],
    )],
};

const PROCESS_DEFINITIONS: Model = Model {
    table: "process_definitions",
    columns: &[
        C::required("id", "serial"),
        C::optional("agent_id", "integer"),
        C::required("service_id", "integer"),
        C::required("engine_process_id", "varchar(255)"),
        C::required("label", "varchar(255)"),
        C::optional("description", "text"),
        C::optional("code", "varchar(255)"),
        C::optional("document_id", "uuid"),
        C::optional("bpmn_xml", "text"),
        C::required("revision", "integer").default("'1'"),
        C::required("lock_version", "integer").default("'1'"),
        C::optional("owner_user_id", "integer"),
        C::required("global_access", "integer").default("'0'"),
        C::required("group_access", "integer").default("'0'"),
        C::required("archived", "boolean").default("'false'"),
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
        "CONSTRAINT ck_process_definition_access CHECK (global_access IN (0,1,2) AND group_access IN (0,1,2))",
        "CONSTRAINT ck_process_definition_exclusive_owner CHECK (agent_id IS NULL OR owner_user_id IS NULL)",
        "CONSTRAINT ck_process_definition_native_storage CHECK (bpmn_xml IS NULL OR (code IS NOT NULL AND document_id IS NULL))",
        "CONSTRAINT ck_process_definition_versions CHECK (revision > 0 AND lock_version > 0)",
        "CONSTRAINT ck_process_definitions_share_kind CHECK (share_kind = 'process')",
        "PRIMARY KEY (id)",
        "UNIQUE (code)",
        "UNIQUE (document_id)",
        "UNIQUE (share_id)",
    ],
    foreign_keys: &[
        "CONSTRAINT fk_process_definitions_share_kind FOREIGN KEY (share_id, share_kind) REFERENCES share_configs (id, resource_kind) DEFERRABLE INITIALLY DEFERRED",
        "FOREIGN KEY (agent_id) REFERENCES agents (id) ON DELETE SET NULL",
        "FOREIGN KEY (created_by) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (deleted_by) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (document_id) REFERENCES documents (id) ON DELETE RESTRICT",
        "FOREIGN KEY (owner_user_id) REFERENCES users (id)",
        "FOREIGN KEY (service_id) REFERENCES services (id) ON DELETE RESTRICT",
        "FOREIGN KEY (share_id) REFERENCES share_configs (id) ON DELETE RESTRICT",
        "FOREIGN KEY (updated_by) REFERENCES users (id) ON DELETE SET NULL",
    ],
    indexes: &[
        I::new("ix_process_definitions_agent_id", &["agent_id"]),
        I::new(
            "ix_process_definitions_engine_process_id",
            &["engine_process_id"],
        ),
        I::new("ix_process_definitions_owner_user_id", &["owner_user_id"]),
        I::new("ix_process_definitions_service_id", &["service_id"]),
        I::sql(
            "uq_process_definitions_active_engine_process",
            true,
            "(service_id, engine_process_id) WHERE deleted_at IS NULL",
        ),
    ],
};

const PROCESS_MESSAGE_DISPATCHES: Model = Model {
    table: "process_message_dispatches",
    columns: &[
        C::required("id", "uuid"),
        C::required("source_occurrence_id", "uuid"),
        C::required("flow_key", "text"),
        C::required("route", "jsonb"),
        C::optional("payload", "jsonb"),
        C::optional("correlation", "varchar(500)"),
        C::required("attempts", "integer").default("'0'"),
        C::required("available_at", "timestamptz").default("now()"),
        C::optional("delivered_at", "timestamptz"),
        C::optional("target_occurrence_id", "uuid"),
        C::optional("target_run_id", "uuid"),
    ],
    constraints: &[
        "PRIMARY KEY (id)",
        "UNIQUE (source_occurrence_id, flow_key)",
    ],
    foreign_keys: &[
        "FOREIGN KEY (source_occurrence_id) REFERENCES process_node_runs (id) ON DELETE CASCADE",
        "FOREIGN KEY (target_occurrence_id) REFERENCES process_node_runs (id) ON DELETE SET NULL",
        "FOREIGN KEY (target_run_id) REFERENCES process_runs (id) ON DELETE SET NULL",
    ],
    indexes: &[
        I::sql(
            "ix_process_message_dispatches_pending",
            false,
            "(available_at, id) WHERE delivered_at IS NULL",
        ),
        I::new(
            "ix_process_message_dispatches_source_occurrence_id",
            &["source_occurrence_id"],
        ),
        I::new(
            "ix_process_message_dispatches_target_occurrence_id",
            &["target_occurrence_id"],
        ),
        I::new(
            "ix_process_message_dispatches_target_run_id",
            &["target_run_id"],
        ),
    ],
};

const PROCESS_NODE_ATTEMPTS: Model = Model {
    table: "process_node_attempts",
    columns: &[
        C::required("id", "uuid"),
        C::required("node_run_id", "uuid"),
        C::required("number", "integer"),
        C::required("status", "varchar(30)").default("'intent'"),
        C::optional("task_id", "uuid"),
        C::optional("child_run_id", "uuid"),
        C::optional("prompt", "text"),
        C::required("input", "jsonb").default("'{}'::jsonb"),
        C::optional("receipt", "jsonb"),
        C::optional("error", "text"),
        C::required("created_at", "timestamptz").default("now()"),
        C::optional("finished_at", "timestamptz"),
    ],
    constraints: &["PRIMARY KEY (id)"],
    foreign_keys: &[
        "FOREIGN KEY (child_run_id) REFERENCES process_runs (id) ON DELETE RESTRICT",
        "FOREIGN KEY (node_run_id) REFERENCES process_node_runs (id) ON DELETE CASCADE",
        "FOREIGN KEY (task_id) REFERENCES tasks (id) ON DELETE RESTRICT",
    ],
    indexes: &[
        I::new("ix_process_node_attempts_node_run_id", &["node_run_id"]),
        I::unique("uq_process_node_attempt_number", &["node_run_id", "number"]),
    ],
};

const PROCESS_NODE_RUNS: Model = Model {
    table: "process_node_runs",
    columns: &[
        C::required("id", "uuid"),
        C::required("run_id", "uuid"),
        C::required("node_key", "varchar(255)"),
        C::required("occurrence", "text"),
        C::required("admission_order", "bigint").default("'0'"),
        C::required("status", "varchar(30)").default("'ready'"),
        C::required("context", "jsonb").default("'{}'::jsonb"),
        C::optional("output", "jsonb"),
        C::optional("started_at", "timestamptz"),
        C::optional("finished_at", "timestamptz"),
    ],
    constraints: &["PRIMARY KEY (id)"],
    foreign_keys: &["FOREIGN KEY (run_id) REFERENCES process_runs (id) ON DELETE CASCADE"],
    indexes: &[
        I::new("ix_process_node_runs_run_id", &["run_id"]),
        I::new("ix_process_node_runs_status", &["status"]),
        I::unique("uq_process_node_occurrence", &["run_id", "occurrence"]),
    ],
};

const PROCESS_PARALLEL_START_GROUPS: Model = Model {
    table: "process_parallel_start_groups",
    columns: &[
        C::required("id", "uuid"),
        C::required("process_id", "integer"),
        C::required("revision", "integer"),
        C::required("node_key", "varchar(255)"),
        C::required("scope_key", "varchar(64)"),
        C::required("received_at", "timestamptz").default("clock_timestamp()"),
        C::required("receipts", "jsonb"),
        C::required("correlation", "jsonb"),
    ],
    constraints: &["PRIMARY KEY (id)"],
    foreign_keys: &[
        "FOREIGN KEY (process_id) REFERENCES process_definitions (id) ON DELETE CASCADE",
    ],
    indexes: &[I::new(
        "ix_process_parallel_start_groups_scope",
        &[
            "process_id",
            "revision",
            "node_key",
            "scope_key",
            "received_at",
            "id",
        ],
    )],
};

const PROCESS_RUN_EVENTS: Model = Model {
    table: "process_run_events",
    columns: &[
        C::required("id", "serial"),
        C::required("run_id", "uuid"),
        C::optional("event_id", "varchar(255)"),
        C::required("source", "varchar(50)"),
        C::required("event_type", "varchar(100)"),
        C::required("payload", "jsonb").default("'{}'::jsonb"),
        C::required("created_at", "timestamptz").default("now()"),
    ],
    constraints: &["PRIMARY KEY (id)"],
    foreign_keys: &["FOREIGN KEY (run_id) REFERENCES process_runs (id) ON DELETE CASCADE"],
    indexes: &[
        I::new("ix_process_run_events_event_type", &["event_type"]),
        I::new("ix_process_run_events_run_id", &["run_id"]),
        I::unique("uq_process_run_events_event", &["run_id", "event_id"]),
    ],
};

const PROCESS_RUN_FILES: Model = Model {
    table: "process_run_files",
    columns: &[
        C::required("id", "uuid"),
        C::required("run_id", "uuid"),
        C::optional("file_id", "uuid"),
        C::required("uri", "text"),
        C::optional("name", "varchar(512)"),
        C::optional("description", "text"),
        C::optional("origin_uri", "text"),
        C::required("position", "integer").default("'0'"),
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
        "FOREIGN KEY (file_id) REFERENCES files (id) ON DELETE RESTRICT",
        "FOREIGN KEY (run_id) REFERENCES process_runs (id) ON DELETE CASCADE",
        "FOREIGN KEY (updated_by) REFERENCES users (id) ON DELETE SET NULL",
    ],
    indexes: &[
        I::new("ix_process_run_files_file_id", &["file_id"]),
        I::new("ix_process_run_files_run_id", &["run_id"]),
        I::sql(
            "uq_process_run_files_uri",
            true,
            "(run_id, uri) WHERE deleted_at IS NULL",
        ),
    ],
};

const PROCESS_RUNS: Model = Model {
    table: "process_runs",
    columns: &[
        C::required("id", "uuid"),
        C::required("process_id", "integer"),
        C::required("data", "jsonb").default("'{}'::jsonb"),
        C::required("data_revision", "integer").default("'1'"),
        C::required("input_provenance", "jsonb").default("'{}'::jsonb"),
        C::optional("parent_run_id", "uuid"),
        C::optional("root_run_id", "uuid"),
        C::optional("caller_node_attempt_id", "uuid"),
        C::required("launcher_agent_id", "integer"),
        C::optional("requester_user_id", "integer"),
        C::optional("task_id", "uuid"),
        C::optional("await_task_id", "uuid"),
        C::required("launch_snapshot", "jsonb").default("'{}'::jsonb"),
        C::required("engine_code", "varchar(50)"),
        C::optional("engine_run_id", "varchar(255)"),
        C::required("correlation_id", "varchar(255)"),
        C::optional("idempotency_key", "varchar(255)"),
        C::optional("content_fingerprint", "varchar(64)"),
        C::required("callback_token", "varchar(64)"),
        C::required("status", "varchar(30)").default("'queued'"),
        C::required("input", "jsonb").default("'{}'::jsonb"),
        C::optional("output", "jsonb"),
        C::required("engine_metadata", "jsonb").default("'{}'::jsonb"),
        C::required("execution_state", "jsonb").default("'{}'::jsonb"),
        C::optional("raw_snapshot", "jsonb"),
        C::optional("analysis", "jsonb"),
        C::optional("error_code", "varchar(100)"),
        C::optional("error_message", "text"),
        C::optional("started_at", "timestamptz"),
        C::optional("finished_at", "timestamptz"),
        C::optional("await_resolved_at", "timestamptz"),
        C::required("created_at", "timestamptz").default("now()"),
        C::optional("created_by", "integer"),
        C::optional("updated_at", "timestamptz"),
        C::optional("updated_by", "integer"),
        C::optional("deleted_at", "timestamptz"),
        C::optional("deleted_by", "integer"),
    ],
    constraints: &[
        "CONSTRAINT ck_process_run_data CHECK (jsonb_typeof(data) = 'object' AND data_revision > 0)",
        "PRIMARY KEY (id)",
    ],
    foreign_keys: &[
        "FOREIGN KEY (await_task_id) REFERENCES tasks (id) ON DELETE SET NULL",
        "FOREIGN KEY (caller_node_attempt_id) REFERENCES process_node_attempts (id) ON DELETE RESTRICT",
        "FOREIGN KEY (created_by) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (deleted_by) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (launcher_agent_id) REFERENCES agents (id)",
        "FOREIGN KEY (parent_run_id) REFERENCES process_runs (id) ON DELETE RESTRICT",
        "FOREIGN KEY (process_id) REFERENCES process_definitions (id)",
        "FOREIGN KEY (requester_user_id) REFERENCES users (id)",
        "FOREIGN KEY (root_run_id) REFERENCES process_runs (id) ON DELETE RESTRICT",
        "FOREIGN KEY (task_id) REFERENCES tasks (id) ON DELETE SET NULL",
        "FOREIGN KEY (updated_by) REFERENCES users (id) ON DELETE SET NULL",
    ],
    indexes: &[
        I::new("ix_process_runs_await_task_id", &["await_task_id"]),
        I::new("ix_process_runs_callback_token", &["callback_token"]),
        I::new(
            "ix_process_runs_caller_node_attempt_id",
            &["caller_node_attempt_id"],
        ),
        I::new(
            "ix_process_runs_content_fingerprint",
            &["content_fingerprint"],
        ),
        I::unique("ix_process_runs_correlation_id", &["correlation_id"]),
        I::new("ix_process_runs_engine_code", &["engine_code"]),
        I::new("ix_process_runs_engine_run_id", &["engine_run_id"]),
        I::new("ix_process_runs_launcher_agent_id", &["launcher_agent_id"]),
        I::new("ix_process_runs_parent_run_id", &["parent_run_id"]),
        I::new("ix_process_runs_process_id", &["process_id"]),
        I::new("ix_process_runs_requester_user_id", &["requester_user_id"]),
        I::new("ix_process_runs_root_run_id", &["root_run_id"]),
        I::new("ix_process_runs_status", &["status"]),
        I::new("ix_process_runs_task_id", &["task_id"]),
        I::sql(
            "uq_process_runs_engine_execution",
            true,
            "(engine_code, engine_run_id) WHERE engine_run_id IS NOT NULL",
        ),
        I::sql(
            "uq_process_runs_explicit_idempotency",
            true,
            "(launcher_agent_id, process_id, idempotency_key) WHERE idempotency_key IS NOT NULL",
        ),
    ],
};

const PROCESS_SIGNAL_DELIVERIES: Model = Model {
    table: "process_signal_deliveries",
    columns: &[
        C::required("id", "uuid"),
        C::required("source_occurrence_id", "uuid"),
        C::required("emission_index", "integer").default("0"),
        C::required("target_occurrence_id", "uuid"),
        C::required("target_node_key", "varchar(255)"),
        C::optional("target_scope_key", "text"),
        C::required("reference", "jsonb"),
        C::optional("payload", "jsonb"),
        C::required("emitted_at", "timestamptz"),
        C::optional("settled_at", "timestamptz"),
        C::optional("accepted", "boolean"),
    ],
    constraints: &[
        "PRIMARY KEY (id)",
        "UNIQUE (source_occurrence_id, emission_index, target_occurrence_id, target_node_key)",
    ],
    foreign_keys: &[
        "FOREIGN KEY (source_occurrence_id) REFERENCES process_node_runs (id) ON DELETE CASCADE",
        "FOREIGN KEY (target_occurrence_id) REFERENCES process_node_runs (id) ON DELETE CASCADE",
    ],
    indexes: &[
        I::sql(
            "ix_process_signal_deliveries_pending",
            false,
            "(emitted_at, id) WHERE settled_at IS NULL",
        ),
        I::new(
            "ix_process_signal_deliveries_source_occurrence_id",
            &["source_occurrence_id"],
        ),
        I::new(
            "ix_process_signal_deliveries_target_occurrence_id",
            &["target_occurrence_id"],
        ),
    ],
};

const PROCESS_SIGNAL_START_DELIVERIES: Model = Model {
    table: "process_signal_start_deliveries",
    columns: &[
        C::required("id", "uuid"),
        C::required("source_occurrence_id", "uuid"),
        C::required("emission_index", "integer").default("0"),
        C::required("target_process_id", "integer"),
        C::required("target_node_key", "varchar(255)"),
        C::required("reference", "jsonb"),
        C::optional("payload", "jsonb"),
        C::required("emitted_at", "timestamptz"),
        C::optional("settled_at", "timestamptz"),
        C::optional("target_run_id", "uuid"),
    ],
    constraints: &[
        "PRIMARY KEY (id)",
        "UNIQUE (source_occurrence_id, emission_index, target_process_id, target_node_key)",
    ],
    foreign_keys: &[
        "FOREIGN KEY (source_occurrence_id) REFERENCES process_node_runs (id) ON DELETE CASCADE",
        "FOREIGN KEY (target_process_id) REFERENCES process_definitions (id) ON DELETE CASCADE",
        "FOREIGN KEY (target_run_id) REFERENCES process_runs (id) ON DELETE SET NULL",
    ],
    indexes: &[
        I::sql(
            "ix_process_signal_start_deliveries_pending",
            false,
            "(emitted_at, id) WHERE settled_at IS NULL",
        ),
        I::new(
            "ix_process_signal_start_deliveries_source_occurrence_id",
            &["source_occurrence_id"],
        ),
        I::new(
            "ix_process_signal_start_deliveries_target_process_id",
            &["target_process_id"],
        ),
        I::new(
            "ix_process_signal_start_deliveries_target_run_id",
            &["target_run_id"],
        ),
    ],
};

const PROCESS_START_JOBS: Model = Model {
    table: "process_start_jobs",
    columns: &[
        C::required("id", "serial"),
        C::required("run_id", "uuid"),
        C::required("status", "varchar(20)").default("'pending'"),
        C::required("attempts", "integer").default("'0'"),
        C::required("available_at", "timestamptz").default("now()"),
        C::optional("locked_at", "timestamptz"),
        C::required("created_at", "timestamptz").default("now()"),
    ],
    constraints: &["PRIMARY KEY (id)"],
    foreign_keys: &["FOREIGN KEY (run_id) REFERENCES process_runs (id) ON DELETE CASCADE"],
    indexes: &[
        I::new("ix_process_start_jobs_available_at", &["available_at"]),
        I::unique("ix_process_start_jobs_run_id", &["run_id"]),
        I::new("ix_process_start_jobs_status", &["status"]),
    ],
};

const PROCESS_VARIABLE_CHANGES: Model = Model {
    table: "process_variable_changes",
    columns: &[
        C::required("id", "bigserial"),
        C::required("run_id", "uuid"),
        C::optional("occurrence_id", "uuid"),
        C::required("name", "text"),
        C::required("origin", "varchar(16)"),
        C::optional("previous", "jsonb"),
        C::optional("value", "jsonb"),
        C::required("at", "timestamptz").default("now()"),
    ],
    constraints: &["PRIMARY KEY (id)"],
    foreign_keys: &[
        "FOREIGN KEY (occurrence_id) REFERENCES process_node_runs (id) ON DELETE CASCADE",
        "FOREIGN KEY (run_id) REFERENCES process_runs (id) ON DELETE CASCADE",
    ],
    indexes: &[
        I::new(
            "ix_process_variable_changes_history",
            &["run_id", "name", "id"],
        ),
        I::new(
            "ix_process_variable_changes_occurrence_id",
            &["occurrence_id"],
        ),
    ],
};
