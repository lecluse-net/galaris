use crate::core::dbadmin::model::{Column as C, Index as I, Model};

pub(super) const MODELS: &[&Model] = &[
    &CONVERSATION_DELIVERY_RESOLUTIONS,
    &CONVERSATION_NOTIFICATION_RESOLUTIONS,
    &CONVERSATION_PROCESS_LINKS,
    &CONVERSATION_ROUND_ATTEMPTS,
    &CONVERSATION_ROUND_MESSAGES,
    &CONVERSATION_ROUNDS,
    &CONVERSATION_TASK_LINKS,
    &DEEP_EVENTS,
    &DEEP_ROOM_MODES,
    &DEEP_SESSIONS,
    &DEEP_SUBMISSIONS,
];

const CONVERSATION_DELIVERY_RESOLUTIONS: Model = Model {
    table: "conversation_delivery_resolutions",
    columns: &[
        C::required("id", "uuid"),
        C::required("round_id", "uuid"),
        C::optional("actor_user_id", "integer"),
        C::required("decision", "varchar(20)"),
        C::required("evidence", "text"),
        C::required("created_at", "timestamptz").default("now()"),
    ],
    constraints: &["PRIMARY KEY (id)", "UNIQUE (round_id)"],
    foreign_keys: &[
        "FOREIGN KEY (actor_user_id) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (round_id) REFERENCES conversation_rounds (id) ON DELETE CASCADE",
    ],
    indexes: &[],
};

const CONVERSATION_NOTIFICATION_RESOLUTIONS: Model = Model {
    table: "conversation_notification_resolutions",
    columns: &[
        C::required("id", "uuid"),
        C::optional("task_link_id", "uuid"),
        C::optional("process_link_id", "uuid"),
        C::required("attempt_number", "integer"),
        C::optional("actor_user_id", "integer"),
        C::required("decision", "varchar(20)"),
        C::required("evidence", "text"),
        C::required("created_at", "timestamptz").default("now()"),
    ],
    constraints: &[
        "CONSTRAINT ck_notification_resolution_target CHECK ((task_link_id IS NULL) <> (process_link_id IS NULL))",
        "CONSTRAINT uq_notification_resolution_process_attempt UNIQUE (process_link_id, attempt_number)",
        "CONSTRAINT uq_notification_resolution_task_attempt UNIQUE (task_link_id, attempt_number)",
        "PRIMARY KEY (id)",
    ],
    foreign_keys: &[
        "FOREIGN KEY (actor_user_id) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (process_link_id) REFERENCES conversation_process_links (id) ON DELETE CASCADE",
        "FOREIGN KEY (task_link_id) REFERENCES conversation_task_links (id) ON DELETE CASCADE",
    ],
    indexes: &[],
};

const CONVERSATION_PROCESS_LINKS: Model = Model {
    table: "conversation_process_links",
    columns: &[
        C::required("id", "uuid"),
        C::required("round_id", "uuid"),
        C::required("process_run_id", "uuid"),
        C::required("action_key", "varchar(200)"),
        C::required("notification_state", "varchar(30)").default("'PENDING'"),
        C::optional("notification_message_id", "uuid"),
        C::optional("notification_lease_token", "uuid"),
        C::optional("notification_lease_expires_at", "timestamptz"),
        C::required("notification_attempt_count", "integer").default("'0'"),
        C::optional("notification_error", "text"),
        C::required("created_at", "timestamptz").default("now()"),
    ],
    constraints: &[
        "CONSTRAINT uq_conversation_process_action UNIQUE (round_id, action_key)",
        "PRIMARY KEY (id)",
    ],
    foreign_keys: &[
        "FOREIGN KEY (notification_message_id) REFERENCES messenger_messages (id) ON DELETE SET NULL",
        "FOREIGN KEY (process_run_id) REFERENCES process_runs (id) ON DELETE CASCADE",
        "FOREIGN KEY (round_id) REFERENCES conversation_rounds (id) ON DELETE CASCADE",
    ],
    indexes: &[
        I::new(
            "ix_conversation_process_links_notification_lease_expires_at",
            &["notification_lease_expires_at"],
        ),
        I::new(
            "ix_conversation_process_links_notification_lease_token",
            &["notification_lease_token"],
        ),
        I::new(
            "ix_conversation_process_links_notification_message_id",
            &["notification_message_id"],
        ),
        I::unique(
            "ix_conversation_process_links_process_run_id",
            &["process_run_id"],
        ),
        I::new("ix_conversation_process_links_round_id", &["round_id"]),
    ],
};

const CONVERSATION_ROUND_ATTEMPTS: Model = Model {
    table: "conversation_round_attempts",
    columns: &[
        C::required("id", "uuid"),
        C::required("round_id", "uuid"),
        C::required("attempt_number", "integer"),
        C::required("worker_id", "varchar(200)"),
        C::required("lease_token", "uuid"),
        C::optional("inference_admission", "jsonb"),
        C::required("status", "varchar(30)").default("'CLAIMED'"),
        C::optional("error", "text"),
        C::required("started_at", "timestamptz").default("now()"),
        C::optional("finished_at", "timestamptz"),
    ],
    constraints: &[
        "CONSTRAINT uq_conversation_round_attempt UNIQUE (round_id, attempt_number)",
        "PRIMARY KEY (id)",
        "UNIQUE (lease_token)",
    ],
    foreign_keys: &["FOREIGN KEY (round_id) REFERENCES conversation_rounds (id) ON DELETE CASCADE"],
    indexes: &[I::new(
        "ix_conversation_round_attempts_round_id",
        &["round_id"],
    )],
};

const CONVERSATION_ROUND_MESSAGES: Model = Model {
    table: "conversation_round_messages",
    columns: &[
        C::required("round_id", "uuid"),
        C::required("message_id", "uuid"),
        C::required("role", "varchar(10)"),
        C::optional("response_sequence", "integer"),
        C::required("sequence", "integer"),
        C::optional("consumed_at", "timestamptz"),
    ],
    constraints: &[
        "CONSTRAINT ck_conversation_round_message_consumed_input CHECK (role = 'input' OR consumed_at IS NULL)",
        "CONSTRAINT ck_conversation_round_message_response CHECK ((role = 'input' AND response_sequence IS NULL) OR (role = 'output' AND response_sequence IS NOT NULL AND response_sequence > 0))",
        "CONSTRAINT ck_conversation_round_message_role CHECK (role IN ('input', 'output'))",
        "CONSTRAINT ck_conversation_round_message_sequence CHECK (sequence > 0)",
        "PRIMARY KEY (round_id, message_id)",
    ],
    foreign_keys: &[
        "FOREIGN KEY (message_id) REFERENCES messenger_messages (id) ON DELETE CASCADE",
        "FOREIGN KEY (round_id) REFERENCES conversation_rounds (id) ON DELETE CASCADE",
    ],
    indexes: &[
        I::new(
            "ix_conversation_round_messages_consumed_at",
            &["consumed_at"],
        ),
        I::new("ix_conversation_round_messages_message_id", &["message_id"]),
        I::sql(
            "uq_conversation_round_input_sequence",
            true,
            "(round_id, sequence) WHERE role = 'input'",
        ),
        I::sql(
            "uq_conversation_round_output_sequence",
            true,
            "(round_id, response_sequence, sequence) WHERE role = 'output'",
        ),
    ],
};

const CONVERSATION_ROUNDS: Model = Model {
    table: "conversation_rounds",
    columns: &[
        C::required("id", "uuid"),
        C::required("room_id", "uuid"),
        C::optional("voice_session_id", "uuid"),
        C::optional("topic_id", "uuid"),
        C::optional("contact_memory_item_id", "uuid"),
        C::optional("requester_user_id", "integer"),
        C::optional("contact_permission_key", "varchar(512)"),
        C::required("contact_authorization_pending", "boolean").default("'false'"),
        C::required("language", "varchar(10)").default("'fr'"),
        C::required("driver_code", "varchar(50)").default("'internal'"),
        C::required("status", "varchar(30)").default("'FROZEN'"),
        C::optional("execution_result", "jsonb"),
        C::optional("process_launch_admission", "jsonb"),
        C::optional("process_preparations", "jsonb"),
        C::optional("encrypted_checkpoint", "text"),
        C::optional("control_action", "varchar(20)"),
        C::required("response_only", "boolean").default("'false'"),
        C::optional("sequence", "integer"),
        C::optional("source_round_id", "uuid"),
        C::optional("resolved_by_round_id", "uuid"),
        C::optional("effective_objective", "text"),
        C::required("delivery_state", "varchar(30)").default("'PENDING'"),
        C::required("effect_started", "boolean").default("'false'"),
        C::optional("effect_started_at", "timestamptz"),
        C::optional("lease_token", "uuid"),
        C::optional("lease_owner", "varchar(200)"),
        C::optional("lease_expires_at", "timestamptz"),
        C::required("attempt_count", "integer").default("'0'"),
        C::optional("last_error", "text"),
        C::optional("first_text_at", "timestamptz"),
        C::optional("first_audio_at", "timestamptz"),
        C::optional("interrupted_at", "timestamptz"),
        C::required("created_at", "timestamptz").default("now()"),
        C::optional("finished_at", "timestamptz"),
    ],
    constraints: &[
        "CONSTRAINT uq_conversation_round_voice_session_sequence UNIQUE (voice_session_id, sequence)",
        "PRIMARY KEY (id)",
    ],
    foreign_keys: &[
        "FOREIGN KEY (contact_memory_item_id) REFERENCES memory_items (id) ON DELETE SET NULL",
        "FOREIGN KEY (requester_user_id) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (resolved_by_round_id) REFERENCES conversation_rounds (id) ON DELETE SET NULL",
        "FOREIGN KEY (room_id) REFERENCES messenger_rooms (id) ON DELETE RESTRICT",
        "FOREIGN KEY (source_round_id) REFERENCES conversation_rounds (id) ON DELETE SET NULL",
        "FOREIGN KEY (topic_id) REFERENCES topics (id) ON DELETE SET NULL",
        "FOREIGN KEY (voice_session_id) REFERENCES voice_sessions (id) ON DELETE CASCADE",
    ],
    indexes: &[
        I::new(
            "ix_conversation_rounds_contact_memory_item_id",
            &["contact_memory_item_id"],
        ),
        I::new(
            "ix_conversation_rounds_lease_expires_at",
            &["lease_expires_at"],
        ),
        I::new("ix_conversation_rounds_lease_token", &["lease_token"]),
        I::new(
            "ix_conversation_rounds_requester_user_id",
            &["requester_user_id"],
        ),
        I::new(
            "ix_conversation_rounds_resolved_by_round_id",
            &["resolved_by_round_id"],
        ),
        I::new("ix_conversation_rounds_room_id", &["room_id"]),
        I::new(
            "ix_conversation_rounds_source_round_id",
            &["source_round_id"],
        ),
        I::new("ix_conversation_rounds_status", &["status"]),
        I::new("ix_conversation_rounds_topic_id", &["topic_id"]),
        I::new(
            "ix_conversation_rounds_voice_session_id",
            &["voice_session_id"],
        ),
        I::sql(
            "uq_conversation_round_frozen_room",
            true,
            "(room_id) WHERE status = 'FROZEN'",
        ),
        I::sql(
            "uq_conversation_round_processing_room",
            true,
            "(room_id) WHERE (status)::text = ANY ((ARRAY['CLAIMED'::character varying, 'RUNNING'::character varying])::text[])",
        ),
    ],
};

const CONVERSATION_TASK_LINKS: Model = Model {
    table: "conversation_task_links",
    columns: &[
        C::required("id", "uuid"),
        C::required("round_id", "uuid"),
        C::required("task_id", "uuid"),
        C::required("action_key", "varchar(200)"),
        C::required("notification_state", "varchar(30)").default("'IDLE'"),
        C::optional("notification_message_id", "uuid"),
        C::optional("notification_lease_token", "uuid"),
        C::optional("notification_lease_expires_at", "timestamptz"),
        C::required("notification_attempt_count", "integer").default("'0'"),
        C::optional("notification_task_attempt_count", "integer"),
        C::optional("notification_error", "text"),
        C::required("created_at", "timestamptz").default("now()"),
    ],
    constraints: &[
        "CONSTRAINT uq_conversation_task_action UNIQUE (round_id, action_key)",
        "PRIMARY KEY (id)",
    ],
    foreign_keys: &[
        "FOREIGN KEY (notification_message_id) REFERENCES messenger_messages (id) ON DELETE SET NULL",
        "FOREIGN KEY (round_id) REFERENCES conversation_rounds (id) ON DELETE CASCADE",
        "FOREIGN KEY (task_id) REFERENCES tasks (id) ON DELETE CASCADE",
    ],
    indexes: &[
        I::new(
            "ix_conversation_task_links_notification_lease_expires_at",
            &["notification_lease_expires_at"],
        ),
        I::new(
            "ix_conversation_task_links_notification_lease_token",
            &["notification_lease_token"],
        ),
        I::new(
            "ix_conversation_task_links_notification_message_id",
            &["notification_message_id"],
        ),
        I::new("ix_conversation_task_links_round_id", &["round_id"]),
        I::unique("ix_conversation_task_links_task_id", &["task_id"]),
    ],
};

const DEEP_EVENTS: Model = Model {
    table: "deep_events",
    columns: &[
        C::required("id", "uuid"),
        C::required("submission_id", "uuid"),
        C::required("sequence", "integer"),
        C::required("kind", "varchar(24)"),
        C::required("payload", "jsonb"),
    ],
    constraints: &[
        "CONSTRAINT uq_deep_event_sequence UNIQUE (submission_id, sequence)",
        "PRIMARY KEY (id)",
    ],
    foreign_keys: &[
        "FOREIGN KEY (submission_id) REFERENCES deep_submissions (id) ON DELETE CASCADE",
    ],
    indexes: &[],
};

const DEEP_ROOM_MODES: Model = Model {
    table: "deep_room_modes",
    columns: &[
        C::required("room_id", "uuid"),
        C::required("enabled", "boolean"),
    ],
    constraints: &["PRIMARY KEY (room_id)"],
    foreign_keys: &["FOREIGN KEY (room_id) REFERENCES messenger_rooms (id) ON DELETE CASCADE"],
    indexes: &[],
};

const DEEP_SESSIONS: Model = Model {
    table: "deep_sessions",
    columns: &[
        C::required("id", "uuid"),
        C::required("room_id", "uuid"),
        C::required("agent_id", "integer"),
        C::required("requester_user_id", "integer"),
        C::optional("workspace_id", "uuid"),
        C::required("workspace_bound", "boolean").default("'false'"),
        C::required("driver_code", "varchar(100)"),
        C::required("target", "jsonb"),
        C::optional("native_session", "varchar(512)"),
        C::optional("native_history", "text"),
        C::optional("fork_native_source", "uuid"),
        C::required("fork_pending", "boolean").default("'false'"),
        C::optional("inference_credential", "text"),
        C::optional("control_credential", "text"),
        C::optional("control_expires_at", "timestamptz"),
        C::required("created_at", "timestamptz").default("now()"),
        C::optional("closed_at", "timestamptz"),
    ],
    constraints: &["PRIMARY KEY (id)"],
    foreign_keys: &[
        "FOREIGN KEY (agent_id) REFERENCES agents (id) ON DELETE CASCADE",
        "FOREIGN KEY (requester_user_id) REFERENCES users (id) ON DELETE CASCADE",
        "FOREIGN KEY (room_id) REFERENCES messenger_rooms (id) ON DELETE CASCADE",
        "FOREIGN KEY (workspace_id) REFERENCES code_workspaces (id) ON DELETE SET NULL",
    ],
    indexes: &[
        I::new("ix_deep_sessions_agent_id", &["agent_id"]),
        I::new("ix_deep_sessions_room_id", &["room_id"]),
        I::new("ix_deep_sessions_workspace_id", &["workspace_id"]),
        I::sql(
            "uq_deep_current_room_session",
            true,
            "(room_id) WHERE closed_at IS NULL",
        ),
    ],
};

const DEEP_SUBMISSIONS: Model = Model {
    table: "deep_submissions",
    columns: &[
        C::required("id", "uuid"),
        C::optional("session_id", "uuid"),
        C::required("message_id", "uuid"),
        C::optional("response_message_id", "uuid"),
        C::required("state", "varchar(20)"),
        C::required("last_sequence", "integer"),
        C::required("stop_requested", "boolean").default("'false'"),
        C::optional("lease_until", "timestamptz"),
        C::optional("lease_token", "uuid"),
        C::optional("inference_admission", "jsonb"),
        C::optional("encrypted_checkpoint", "text"),
        C::optional("encrypted_native_history", "text"),
        C::optional("redirects_submission_id", "uuid"),
        C::required("created_at", "timestamptz").default("now()"),
    ],
    constraints: &["PRIMARY KEY (id)", "UNIQUE (message_id)"],
    foreign_keys: &[
        "FOREIGN KEY (message_id) REFERENCES messenger_messages (id) ON DELETE CASCADE",
        "FOREIGN KEY (redirects_submission_id) REFERENCES deep_submissions (id) ON DELETE SET NULL",
        "FOREIGN KEY (response_message_id) REFERENCES messenger_messages (id) ON DELETE SET NULL",
        "FOREIGN KEY (session_id) REFERENCES deep_sessions (id) ON DELETE CASCADE",
    ],
    indexes: &[
        I::new(
            "ix_deep_submissions_redirects_submission_id",
            &["redirects_submission_id"],
        ),
        I::new("ix_deep_submissions_session_id", &["session_id"]),
        I::new("ix_deep_submissions_state", &["state"]),
        I::sql(
            "uq_deep_active_submission",
            true,
            "(session_id) WHERE (state)::text = 'running'::text",
        ),
    ],
};
