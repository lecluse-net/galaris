use crate::core::dbadmin::model::{Column as C, Index as I, Model};

pub(super) const MODELS: &[&Model] = &[
    &CALENDAR_ACTIONS,
    &CALENDAR_EVENT_EXCEPTIONS,
    &CALENDAR_EVENT_REVISIONS,
    &CALENDAR_EVENTS,
    &CALENDAR_FEEDS,
    &CALENDAR_OCCURRENCES,
    &CALENDAR_PROJECTION_WINDOWS,
    &CALENDAR_SYNC_OPERATIONS,
    &CALENDAR_SYNC_RUNS,
    &CALENDAR_TRIGGERS,
];

const CALENDAR_ACTIONS: Model = Model {
    table: "calendar_actions",
    columns: &[
        C::required("id", "uuid"),
        C::required("event_id", "uuid"),
        C::optional("recurrence_key", "varchar(100)"),
        C::required("anchor", "varchar(8)").default("'start'"),
        C::required("offset_minutes", "integer").default("'0'"),
        C::required("instructions_encrypted", "text"),
        C::required("active", "boolean").default("'true'"),
        C::required("revision", "integer").default("'1'"),
        C::required("max_lateness_minutes", "integer").default("'60'"),
        C::required("created_at", "timestamptz").default("now()"),
        C::optional("created_by", "integer"),
        C::optional("updated_at", "timestamptz"),
        C::optional("updated_by", "integer"),
        C::optional("deleted_at", "timestamptz"),
        C::optional("deleted_by", "integer"),
    ],
    constraints: &[
        "CONSTRAINT ck_calendar_action_anchor CHECK (anchor IN ('start', 'end'))",
        "CONSTRAINT ck_calendar_action_lateness CHECK (max_lateness_minutes >= 0)",
        "PRIMARY KEY (id)",
    ],
    foreign_keys: &[
        "FOREIGN KEY (created_by) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (deleted_by) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (event_id) REFERENCES calendar_events (id)",
        "FOREIGN KEY (updated_by) REFERENCES users (id) ON DELETE SET NULL",
    ],
    indexes: &[I::new("ix_calendar_actions_event_id", &["event_id"])],
};

const CALENDAR_EVENT_EXCEPTIONS: Model = Model {
    table: "calendar_event_exceptions",
    columns: &[
        C::required("id", "uuid"),
        C::required("event_id", "uuid"),
        C::required("recurrence_key", "varchar(100)"),
        C::required("content_encrypted", "text"),
    ],
    constraints: &[
        "CONSTRAINT uq_calendar_exception UNIQUE (event_id, recurrence_key)",
        "PRIMARY KEY (id)",
    ],
    foreign_keys: &["FOREIGN KEY (event_id) REFERENCES calendar_events (id)"],
    indexes: &[I::new(
        "ix_calendar_event_exceptions_event_id",
        &["event_id"],
    )],
};

const CALENDAR_EVENT_REVISIONS: Model = Model {
    table: "calendar_event_revisions",
    columns: &[
        C::required("id", "uuid"),
        C::required("event_id", "uuid"),
        C::optional("contact_id", "uuid"),
        C::optional("process_definition_id", "integer"),
        C::required("revision", "integer"),
        C::required("content_encrypted", "text"),
        C::required("deleting", "boolean"),
        C::required("created_at", "timestamptz").default("now()"),
    ],
    constraints: &[
        "CONSTRAINT uq_calendar_event_revision UNIQUE (event_id, revision)",
        "PRIMARY KEY (id)",
    ],
    foreign_keys: &[
        "FOREIGN KEY (contact_id) REFERENCES memory_items (id)",
        "FOREIGN KEY (event_id) REFERENCES calendar_events (id)",
        "FOREIGN KEY (process_definition_id) REFERENCES process_definitions (id)",
    ],
    indexes: &[
        I::new("ix_calendar_event_revisions_contact_id", &["contact_id"]),
        I::new("ix_calendar_event_revisions_event_id", &["event_id"]),
        I::new(
            "ix_calendar_event_revisions_process_definition_id",
            &["process_definition_id"],
        ),
    ],
};

const CALENDAR_EVENTS: Model = Model {
    table: "calendar_events",
    columns: &[
        C::required("id", "uuid"),
        C::required("calendar_id", "integer"),
        C::required("uid", "varchar(255)"),
        C::optional("contact_id", "uuid"),
        C::optional("process_definition_id", "integer"),
        C::required("process_scheduled_by_agent", "boolean").default("'false'"),
        C::required("content_encrypted", "text"),
        C::required("content_hash", "varchar(64)"),
        C::required("start_at", "timestamptz"),
        C::required("end_at", "timestamptz"),
        C::required("recurring", "boolean").default("'false'"),
        C::required("has_actions", "boolean").default("'false'"),
        C::optional("actions_planned_until", "timestamptz"),
        C::required("revision", "integer").default("'1'"),
        C::optional("remote_href_encrypted", "text"),
        C::optional("remote_href_hash", "varchar(64)"),
        C::optional("remote_etag", "varchar(500)"),
        C::required("synced_revision", "integer").default("'0'"),
        C::optional("remote_content_encrypted", "text"),
        C::required("conflict", "boolean").default("'false'"),
        C::optional("parent_event_id", "uuid"),
        C::required("created_at", "timestamptz").default("now()"),
        C::optional("created_by", "integer"),
        C::optional("updated_at", "timestamptz"),
        C::optional("updated_by", "integer"),
        C::optional("deleted_at", "timestamptz"),
        C::optional("deleted_by", "integer"),
    ],
    constraints: &[
        "CONSTRAINT ck_calendar_event_revision CHECK (revision > 0 AND synced_revision >= 0)",
        "CONSTRAINT uq_calendar_event_remote_href UNIQUE (calendar_id, remote_href_hash)",
        "CONSTRAINT uq_calendar_event_uid UNIQUE (calendar_id, uid)",
        "PRIMARY KEY (id)",
    ],
    foreign_keys: &[
        "FOREIGN KEY (calendar_id) REFERENCES calendar_feeds (id)",
        "FOREIGN KEY (contact_id) REFERENCES memory_items (id)",
        "FOREIGN KEY (created_by) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (deleted_by) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (parent_event_id) REFERENCES calendar_events (id)",
        "FOREIGN KEY (process_definition_id) REFERENCES process_definitions (id)",
        "FOREIGN KEY (updated_by) REFERENCES users (id) ON DELETE SET NULL",
    ],
    indexes: &[
        I::new("ix_calendar_events_calendar_id", &["calendar_id"]),
        I::new("ix_calendar_events_contact_id", &["contact_id"]),
        I::new("ix_calendar_events_parent_event_id", &["parent_event_id"]),
        I::new(
            "ix_calendar_events_process_definition_id",
            &["process_definition_id"],
        ),
        I::sql(
            "ix_calendar_events_recurring",
            false,
            "(calendar_id) WHERE recurring AND deleted_at IS NULL",
        ),
    ],
};

const CALENDAR_FEEDS: Model = Model {
    table: "calendar_feeds",
    columns: &[
        C::required("id", "serial"),
        C::required("connection_id", "integer"),
        C::required("label", "varchar(200)"),
        C::optional("owner_label", "varchar(200)"),
        C::required("source_kind", "varchar(16)").default("'ical'"),
        C::required("timezone", "varchar(80)").default("'Europe/Paris'"),
        C::required("is_default", "boolean").default("'false'"),
        C::required("active", "boolean").default("'true'"),
        C::required("writable", "boolean").default("'false'"),
        C::required("actions_enabled", "boolean").default("'true'"),
        C::optional("url_encrypted", "text"),
        C::optional("source_root_encrypted", "text"),
        C::optional("username_encrypted", "text"),
        C::optional("password_encrypted", "text"),
        C::optional("sync_token_encrypted", "text"),
        C::optional("remote_etag", "varchar(500)"),
        C::required("source_revision", "integer").default("'1'"),
        C::required("initialized", "boolean").default("'false'"),
        C::required("sync_requested", "boolean").default("'true'"),
        C::required("sync_interval_hours", "integer").default("'2'"),
        C::optional("next_sync_at", "timestamptz"),
        C::required("failure_count", "integer").default("'0'"),
        C::optional("lease_token", "uuid"),
        C::optional("lease_expires_at", "timestamptz"),
        C::optional("last_synced_at", "timestamptz"),
        C::optional("last_checked_at", "timestamptz"),
        C::optional("last_error", "varchar(500)"),
        C::required("created_at", "timestamptz").default("now()"),
        C::optional("created_by", "integer"),
        C::optional("updated_at", "timestamptz"),
        C::optional("updated_by", "integer"),
        C::optional("deleted_at", "timestamptz"),
        C::optional("deleted_by", "integer"),
    ],
    constraints: &[
        "CONSTRAINT ck_calendar_feed_source_kind CHECK (source_kind IN ('internal', 'ical', 'caldav', 'google', 'microsoft', 'icloud'))",
        "CONSTRAINT ck_calendar_feed_sync_interval CHECK (sync_interval_hours BETWEEN 1 AND 8760)",
        "PRIMARY KEY (id)",
    ],
    foreign_keys: &[
        "FOREIGN KEY (connection_id) REFERENCES connections (id)",
        "FOREIGN KEY (created_by) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (deleted_by) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (updated_by) REFERENCES users (id) ON DELETE SET NULL",
    ],
    indexes: &[
        I::new("ix_calendar_feeds_connection_id", &["connection_id"]),
        I::new(
            "ix_calendar_feeds_due",
            &["active", "sync_requested", "last_synced_at"],
        ),
        I::sql(
            "uq_calendar_default_connection",
            true,
            "(connection_id) WHERE is_default AND deleted_at IS NULL",
        ),
    ],
};

const CALENDAR_OCCURRENCES: Model = Model {
    table: "calendar_occurrences",
    columns: &[
        C::required("id", "uuid"),
        C::required("calendar_id", "integer"),
        C::required("event_id", "uuid"),
        C::required("recurrence_key", "varchar(100)"),
        C::required("event_revision", "integer"),
        C::required("start_at", "timestamptz"),
        C::required("end_at", "timestamptz"),
        C::required("transparent", "boolean"),
        C::required("cancelled", "boolean"),
        C::required("payload_encrypted", "text"),
    ],
    constraints: &[
        "CONSTRAINT uq_calendar_occurrence UNIQUE (event_id, recurrence_key)",
        "PRIMARY KEY (id)",
    ],
    foreign_keys: &[
        "FOREIGN KEY (calendar_id) REFERENCES calendar_feeds (id)",
        "FOREIGN KEY (event_id) REFERENCES calendar_events (id)",
    ],
    indexes: &[
        I::new("ix_calendar_occurrences_calendar_id", &["calendar_id"]),
        I::new("ix_calendar_occurrences_event_id", &["event_id"]),
        I::new(
            "ix_calendar_occurrences_window",
            &["calendar_id", "start_at", "end_at"],
        ),
    ],
};

const CALENDAR_PROJECTION_WINDOWS: Model = Model {
    table: "calendar_projection_windows",
    columns: &[
        C::required("id", "uuid"),
        C::required("event_id", "uuid"),
        C::required("event_revision", "integer"),
        C::required("start_at", "timestamptz"),
        C::required("end_at", "timestamptz"),
        C::required("built_at", "timestamptz").default("now()"),
    ],
    constraints: &[
        "CONSTRAINT uq_calendar_projection_window UNIQUE (event_id, event_revision, start_at, end_at)",
        "PRIMARY KEY (id)",
    ],
    foreign_keys: &["FOREIGN KEY (event_id) REFERENCES calendar_events (id)"],
    indexes: &[
        I::new("ix_calendar_projection_expiry", &["built_at", "event_id"]),
        I::new("ix_calendar_projection_windows_event_id", &["event_id"]),
    ],
};

const CALENDAR_SYNC_OPERATIONS: Model = Model {
    table: "calendar_sync_operations",
    columns: &[
        C::required("id", "uuid"),
        C::required("calendar_id", "integer"),
        C::required("event_id", "uuid"),
        C::required("revision", "integer"),
        C::required("deleting", "boolean"),
        C::required("content_encrypted", "text"),
        C::required("content_hash", "varchar(64)"),
        C::required("state", "varchar(16)").default("'pending'"),
        C::required("attempts", "integer").default("'0'"),
        C::optional("error_message", "varchar(500)"),
        C::required("created_at", "timestamptz").default("now()"),
        C::optional("completed_at", "timestamptz"),
    ],
    constraints: &[
        "CONSTRAINT ck_calendar_sync_state CHECK (state IN ('pending', 'success', 'conflict', 'error'))",
        "CONSTRAINT uq_calendar_sync_revision UNIQUE (event_id, revision)",
        "PRIMARY KEY (id)",
    ],
    foreign_keys: &[
        "FOREIGN KEY (calendar_id) REFERENCES calendar_feeds (id)",
        "FOREIGN KEY (event_id) REFERENCES calendar_events (id)",
    ],
    indexes: &[
        I::new("ix_calendar_sync_operations_calendar_id", &["calendar_id"]),
        I::new("ix_calendar_sync_operations_event_id", &["event_id"]),
        I::sql(
            "ix_calendar_sync_pending",
            false,
            "(calendar_id, created_at) WHERE (state)::text = ANY ((ARRAY['pending'::character varying, 'error'::character varying])::text[])",
        ),
    ],
};

const CALENDAR_SYNC_RUNS: Model = Model {
    table: "calendar_sync_runs",
    columns: &[
        C::required("id", "uuid"),
        C::required("calendar_id", "integer"),
        C::required("source_revision", "integer"),
        C::required("stage", "varchar(40)"),
        C::required("state", "varchar(16)"),
        C::optional("error_category", "varchar(100)"),
        C::optional("operation_id", "uuid"),
        C::optional("http_status", "integer"),
        C::optional("error_location", "varchar(300)"),
        C::required("progress", "jsonb").default("'{}'"),
        C::required("started_at", "timestamptz").default("now()"),
        C::optional("finished_at", "timestamptz"),
    ],
    constraints: &["PRIMARY KEY (id)"],
    foreign_keys: &[
        "FOREIGN KEY (calendar_id) REFERENCES calendar_feeds (id)",
        "FOREIGN KEY (operation_id) REFERENCES calendar_sync_operations (id)",
    ],
    indexes: &[
        I::new("ix_calendar_sync_runs_calendar_id", &["calendar_id"]),
        I::new(
            "ix_calendar_sync_runs_recent",
            &["calendar_id", "started_at"],
        ),
    ],
};

const CALENDAR_TRIGGERS: Model = Model {
    table: "calendar_triggers",
    columns: &[
        C::required("id", "uuid"),
        C::required("calendar_id", "integer"),
        C::required("event_id", "uuid"),
        C::required("recurrence_key", "varchar(100)"),
        C::required("action_key", "varchar(100)"),
        C::optional("action_revision", "integer"),
        C::required("launch_number", "integer").default("'0'"),
        C::required("event_revision", "integer"),
        C::required("fingerprint", "varchar(64)"),
        C::required("trigger_kind", "varchar(16)").default("'alarm'"),
        C::required("event_uid", "varchar(255)"),
        C::required("occurrence_at", "timestamptz"),
        C::required("max_lateness_minutes", "integer").default("'60'"),
        C::optional("task_id", "uuid"),
        C::optional("process_run_id", "uuid"),
        C::required("status", "varchar(16)").default("'scheduled'"),
        C::optional("error_message", "varchar(500)"),
        C::required("dispatch_encrypted", "text"),
        C::optional("lease_token", "uuid"),
        C::optional("lease_expires_at", "timestamptz"),
        C::required("created_at", "timestamptz").default("now()"),
        C::optional("completed_at", "timestamptz"),
    ],
    constraints: &[
        "CONSTRAINT ck_calendar_trigger_status CHECK (status IN ('scheduled', 'pending', 'submitted', 'error', 'cancelled', 'skipped'))",
        "CONSTRAINT uq_calendar_action_launch UNIQUE (event_id, recurrence_key, action_key, launch_number)",
        "CONSTRAINT uq_calendar_trigger_fingerprint UNIQUE (calendar_id, fingerprint)",
        "PRIMARY KEY (id)",
    ],
    foreign_keys: &[
        "FOREIGN KEY (calendar_id) REFERENCES calendar_feeds (id)",
        "FOREIGN KEY (event_id) REFERENCES calendar_events (id)",
        "FOREIGN KEY (process_run_id) REFERENCES process_runs (id) ON DELETE SET NULL",
        "FOREIGN KEY (task_id) REFERENCES tasks (id) ON DELETE SET NULL",
    ],
    indexes: &[
        I::new(
            "ix_calendar_triggers_calendar_created",
            &["calendar_id", "created_at"],
        ),
        I::new("ix_calendar_triggers_calendar_id", &["calendar_id"]),
        I::sql(
            "ix_calendar_triggers_due",
            false,
            "(occurrence_at) WHERE (status)::text = ANY ((ARRAY['scheduled'::character varying, 'pending'::character varying, 'error'::character varying])::text[])",
        ),
        I::new("ix_calendar_triggers_event_id", &["event_id"]),
        I::new("ix_calendar_triggers_process_run_id", &["process_run_id"]),
    ],
};
