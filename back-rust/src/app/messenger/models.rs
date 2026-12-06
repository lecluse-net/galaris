use crate::core::dbadmin::model::{Column as C, Index as I, Model};

pub(super) const MODELS: &[&Model] = &[
    &MESSENGER_FILES,
    &MESSENGER_INTERACTIONS,
    &MESSENGER_LISTENER_STATE,
    &MESSENGER_MESSAGE_FILES,
    &MESSENGER_MESSAGES,
    &MESSENGER_ROOM_USERS,
    &MESSENGER_ROOMS,
    &MESSENGER_USERS,
    &PERMISSION_DECISIONS,
];

const MESSENGER_FILES: Model = Model {
    table: "messenger_files",
    columns: &[
        C::required("id", "uuid"),
        C::required("connection_id", "integer"),
        C::optional("external_identifier", "varchar(512)"),
        C::required("name", "varchar(512)").default("''"),
        C::required("mime_type", "varchar(255)").default("''"),
        C::optional("size_bytes", "bigint"),
        C::required("kind", "varchar(20)").default("'other'"),
        C::optional("remote_url", "text"),
        C::required("created_at", "timestamptz").default("now()"),
        C::optional("created_by", "integer"),
        C::optional("updated_at", "timestamptz"),
        C::optional("updated_by", "integer"),
        C::optional("deleted_at", "timestamptz"),
        C::optional("deleted_by", "integer"),
    ],
    constraints: &[
        "CONSTRAINT uq_messenger_file_connection_external UNIQUE (connection_id, external_identifier)",
        "PRIMARY KEY (id)",
    ],
    foreign_keys: &[
        "FOREIGN KEY (connection_id) REFERENCES connections (id) ON DELETE CASCADE",
        "FOREIGN KEY (created_by) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (deleted_by) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (updated_by) REFERENCES users (id) ON DELETE SET NULL",
    ],
    indexes: &[I::new(
        "ix_messenger_files_connection_id",
        &["connection_id"],
    )],
};

const MESSENGER_INTERACTIONS: Model = Model {
    table: "messenger_interactions",
    columns: &[
        C::required("id", "uuid"),
        C::required("reference", "varchar(12)"),
        C::required("kind", "varchar(100)"),
        C::required("status", "varchar(20)").default("'PENDING'"),
        C::optional("agent_id", "integer"),
        C::optional("connection_id", "integer"),
        C::optional("service_id", "integer"),
        C::optional("room_id", "varchar(512)"),
        C::optional("user_id", "varchar(512)"),
        C::required("title", "varchar(500)"),
        C::required("body", "text").default("''"),
        C::required("options", "jsonb"),
        C::required("free_text", "boolean").default("'false'"),
        C::required("metadata", "jsonb"),
        C::optional("prompt_message_id", "varchar(200)"),
        C::optional("resolution", "jsonb"),
        C::optional("processing_token", "uuid"),
        C::optional("processing_expires_at", "timestamptz"),
        C::optional("expires_at", "timestamptz"),
        C::required("created_at", "timestamptz").default("now()"),
        C::optional("resolved_at", "timestamptz"),
    ],
    constraints: &["PRIMARY KEY (id)"],
    foreign_keys: &["FOREIGN KEY (connection_id) REFERENCES connections (id) ON DELETE SET NULL"],
    indexes: &[
        I::new("ix_messenger_interactions_agent_id", &["agent_id"]),
        I::new(
            "ix_messenger_interactions_connection_id",
            &["connection_id"],
        ),
        I::new("ix_messenger_interactions_expires_at", &["expires_at"]),
        I::new("ix_messenger_interactions_kind", &["kind"]),
        I::new(
            "ix_messenger_interactions_processing_expires_at",
            &["processing_expires_at"],
        ),
        I::unique("ix_messenger_interactions_reference", &["reference"]),
        I::new("ix_messenger_interactions_room_id", &["room_id"]),
        I::new("ix_messenger_interactions_service_id", &["service_id"]),
        I::new("ix_messenger_interactions_status", &["status"]),
        I::new("ix_messenger_interactions_user_id", &["user_id"]),
    ],
};

const MESSENGER_LISTENER_STATE: Model = Model {
    table: "messenger_listener_state",
    columns: &[
        C::required("connection_id", "integer"),
        C::required("platform", "varchar(50)"),
        C::optional("cursor", "text"),
        C::required("protocol_cursors", "jsonb").default("'{}'::jsonb"),
        C::required("available", "boolean").default("'false'"),
        C::required("reconnect_count", "integer").default("'0'"),
        C::optional("last_event_at", "timestamptz"),
        C::optional("last_error", "text"),
        C::required("updated_at", "timestamptz").default("now()"),
    ],
    constraints: &["PRIMARY KEY (connection_id)"],
    foreign_keys: &["FOREIGN KEY (connection_id) REFERENCES connections (id) ON DELETE CASCADE"],
    indexes: &[I::new(
        "ix_messenger_listener_state_platform",
        &["platform"],
    )],
};

const MESSENGER_MESSAGE_FILES: Model = Model {
    table: "messenger_message_files",
    columns: &[
        C::required("message_id", "uuid"),
        C::required("position", "integer"),
        C::required("file_id", "uuid"),
    ],
    constraints: &["PRIMARY KEY (message_id, position)"],
    foreign_keys: &[
        "FOREIGN KEY (file_id) REFERENCES messenger_files (id) ON DELETE CASCADE",
        "FOREIGN KEY (message_id) REFERENCES messenger_messages (id) ON DELETE CASCADE",
    ],
    indexes: &[I::new("ix_messenger_message_files_file_id", &["file_id"])],
};

const MESSENGER_MESSAGES: Model = Model {
    table: "messenger_messages",
    columns: &[
        C::required("id", "uuid"),
        C::required("journal_position", "bigint").generated("GENERATED BY DEFAULT AS IDENTITY"),
        C::required("connection_id", "integer"),
        C::optional("service_id", "integer"),
        C::required("platform", "varchar(50)"),
        C::required("remote_message_id", "varchar(512)"),
        C::required("direction", "varchar(16)"),
        C::optional("messenger_room_id", "uuid"),
        C::optional("messenger_user_id", "uuid"),
        C::optional("sender_messenger_user_id", "uuid"),
        C::required("counts_as_unread", "boolean").default("'true'"),
        C::optional("requester_user_id", "integer"),
        C::optional("room_id", "varchar(512)"),
        C::optional("user_id", "varchar(512)"),
        C::optional("topic_id", "uuid"),
        C::required("topic_overridden", "boolean").default("'false'"),
        C::optional("contact_memory_item_id", "uuid"),
        C::required("text", "text").default("''"),
        C::required("attachments", "jsonb").default("'[]'"),
        C::optional("reply_to", "varchar(512)"),
        C::required("status", "varchar(50)").default("'accepted'"),
        C::optional("last_error", "text"),
        C::required("metadata", "jsonb").default("'{}'"),
        C::required("created_at", "timestamptz").default("now()"),
        C::optional("created_by", "integer"),
        C::optional("updated_at", "timestamptz"),
        C::optional("updated_by", "integer"),
        C::optional("deleted_at", "timestamptz"),
        C::optional("deleted_by", "integer"),
    ],
    constraints: &[
        "CONSTRAINT uq_messenger_message_remote_direction UNIQUE (connection_id, remote_message_id, direction)",
        "PRIMARY KEY (id)",
    ],
    foreign_keys: &[
        "FOREIGN KEY (connection_id) REFERENCES connections (id) ON DELETE CASCADE",
        "FOREIGN KEY (contact_memory_item_id) REFERENCES memory_items (id) ON DELETE SET NULL",
        "FOREIGN KEY (created_by) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (deleted_by) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (messenger_room_id) REFERENCES messenger_rooms (id) ON DELETE RESTRICT",
        "FOREIGN KEY (messenger_user_id) REFERENCES messenger_users (id) ON DELETE RESTRICT",
        "FOREIGN KEY (requester_user_id) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (sender_messenger_user_id) REFERENCES messenger_users (id) ON DELETE RESTRICT",
        "FOREIGN KEY (topic_id) REFERENCES topics (id) ON DELETE SET NULL",
        "FOREIGN KEY (updated_by) REFERENCES users (id) ON DELETE SET NULL",
    ],
    indexes: &[
        I::new("ix_messenger_messages_connection_id", &["connection_id"]),
        I::new(
            "ix_messenger_messages_contact_memory_item_id",
            &["contact_memory_item_id"],
        ),
        I::new(
            "ix_messenger_messages_conversation_time",
            &["connection_id", "room_id", "created_at"],
        ),
        I::new(
            "ix_messenger_messages_counts_as_unread",
            &["counts_as_unread"],
        ),
        I::new("ix_messenger_messages_direction", &["direction"]),
        I::unique(
            "ix_messenger_messages_journal_position",
            &["journal_position"],
        ),
        I::new(
            "ix_messenger_messages_messenger_room_id",
            &["messenger_room_id"],
        ),
        I::new(
            "ix_messenger_messages_messenger_user_id",
            &["messenger_user_id"],
        ),
        I::new("ix_messenger_messages_platform", &["platform"]),
        I::new(
            "ix_messenger_messages_requester_user_id",
            &["requester_user_id"],
        ),
        I::new("ix_messenger_messages_room_id", &["room_id"]),
        I::new(
            "ix_messenger_messages_room_time",
            &["messenger_room_id", "created_at", "id"],
        ),
        I::new(
            "ix_messenger_messages_sender_messenger_user_id",
            &["sender_messenger_user_id"],
        ),
        I::new("ix_messenger_messages_service_id", &["service_id"]),
        I::new("ix_messenger_messages_status", &["status"]),
        I::new("ix_messenger_messages_topic_id", &["topic_id"]),
        I::new("ix_messenger_messages_user_id", &["user_id"]),
    ],
};

const MESSENGER_ROOM_USERS: Model = Model {
    table: "messenger_room_users",
    columns: &[
        C::required("room_id", "uuid"),
        C::required("user_id", "uuid"),
        C::required("role", "varchar(20)").default("'member'"),
        C::required("joined_at", "timestamptz").default("now()"),
        C::required("muted", "boolean").default("'false'"),
        C::optional("custom_label", "varchar(500)"),
        C::required("show_last_message", "boolean").default("'true'"),
        C::required("archived", "boolean").default("'false'"),
        C::optional("last_read_message_id", "uuid"),
        C::optional("read_through_position", "bigint"),
    ],
    constraints: &[
        "CONSTRAINT ck_messenger_room_user_role CHECK (role IN ('owner', 'manager', 'member'))",
        "PRIMARY KEY (room_id, user_id)",
    ],
    foreign_keys: &[
        "FOREIGN KEY (last_read_message_id) REFERENCES messenger_messages (id) ON DELETE SET NULL",
        "FOREIGN KEY (room_id) REFERENCES messenger_rooms (id) ON DELETE CASCADE",
        "FOREIGN KEY (user_id) REFERENCES messenger_users (id) ON DELETE CASCADE",
    ],
    indexes: &[
        I::new(
            "ix_messenger_room_users_last_read_message_id",
            &["last_read_message_id"],
        ),
        I::new(
            "ix_messenger_room_users_read_through_position",
            &["read_through_position"],
        ),
        I::new("ix_messenger_room_users_role", &["role"]),
    ],
};

const MESSENGER_ROOMS: Model = Model {
    table: "messenger_rooms",
    columns: &[
        C::required("id", "uuid"),
        C::required("connection_id", "integer"),
        C::required("external_id", "varchar(512)"),
        C::required("label", "varchar(500)"),
        C::required("kind", "varchar(20)").default("'group'"),
        C::required("conversation_type", "varchar(20)"),
        C::optional("topic_id", "uuid"),
        C::required("created_at", "timestamptz").default("now()"),
        C::optional("created_by", "integer"),
        C::optional("updated_at", "timestamptz"),
        C::optional("updated_by", "integer"),
        C::optional("deleted_at", "timestamptz"),
        C::optional("deleted_by", "integer"),
    ],
    constraints: &[
        "CONSTRAINT uq_messenger_room_connection_external UNIQUE (connection_id, external_id)",
        "PRIMARY KEY (id)",
    ],
    foreign_keys: &[
        "FOREIGN KEY (connection_id) REFERENCES connections (id) ON DELETE CASCADE",
        "FOREIGN KEY (created_by) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (deleted_by) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (topic_id) REFERENCES topics (id) ON DELETE SET NULL",
        "FOREIGN KEY (updated_by) REFERENCES users (id) ON DELETE SET NULL",
    ],
    indexes: &[
        I::new("ix_messenger_rooms_connection_id", &["connection_id"]),
        I::new("ix_messenger_rooms_topic_id", &["topic_id"]),
    ],
};

const MESSENGER_USERS: Model = Model {
    table: "messenger_users",
    columns: &[
        C::required("id", "uuid"),
        C::required("service_id", "integer"),
        C::optional("agent_id", "integer"),
        C::optional("galaris_user_id", "integer"),
        C::required("external_id", "varchar(512)"),
        C::required("display_name", "varchar(500)").default("''"),
        C::required("is_ai", "boolean").default("'false'"),
        C::required("created_at", "timestamptz").default("now()"),
        C::optional("created_by", "integer"),
        C::optional("updated_at", "timestamptz"),
        C::optional("updated_by", "integer"),
        C::optional("deleted_at", "timestamptz"),
        C::optional("deleted_by", "integer"),
    ],
    constraints: &[
        "CONSTRAINT ck_messenger_user_agent_is_ai CHECK (agent_id IS NULL OR is_ai)",
        "CONSTRAINT uq_messenger_user_tool_external UNIQUE (service_id, external_id)",
        "CONSTRAINT uq_messenger_user_tool_galaris_user UNIQUE (service_id, galaris_user_id)",
        "PRIMARY KEY (id)",
    ],
    foreign_keys: &[
        "FOREIGN KEY (agent_id) REFERENCES agents (id) ON DELETE SET NULL",
        "FOREIGN KEY (created_by) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (deleted_by) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (galaris_user_id) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (service_id) REFERENCES services (id) ON DELETE RESTRICT",
        "FOREIGN KEY (updated_by) REFERENCES users (id) ON DELETE SET NULL",
    ],
    indexes: &[
        I::new("ix_messenger_users_agent_id", &["agent_id"]),
        I::new("ix_messenger_users_galaris_user_id", &["galaris_user_id"]),
        I::new("ix_messenger_users_is_ai", &["is_ai"]),
        I::new("ix_messenger_users_service_id", &["service_id"]),
    ],
};

const PERMISSION_DECISIONS: Model = Model {
    table: "permission_decisions",
    columns: &[
        C::required("id", "uuid"),
        C::required("agent_id", "integer"),
        C::required("permission_key", "varchar(512)"),
        C::required("question", "text"),
        C::optional("allowed", "boolean"),
        C::required("approver_user_id", "integer"),
        C::optional("answered_at", "timestamptz"),
        C::optional("interaction_id", "uuid"),
        C::optional("notification_after", "timestamptz"),
        C::required("created_at", "timestamptz").default("now()"),
        C::optional("created_by", "integer"),
        C::optional("updated_at", "timestamptz"),
        C::optional("updated_by", "integer"),
        C::optional("deleted_at", "timestamptz"),
        C::optional("deleted_by", "integer"),
    ],
    constraints: &["PRIMARY KEY (id)"],
    foreign_keys: &[
        "FOREIGN KEY (agent_id) REFERENCES agents (id) ON DELETE CASCADE",
        "FOREIGN KEY (approver_user_id) REFERENCES users (id)",
        "FOREIGN KEY (created_by) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (deleted_by) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (interaction_id) REFERENCES messenger_interactions (id)",
        "FOREIGN KEY (updated_by) REFERENCES users (id) ON DELETE SET NULL",
    ],
    indexes: &[
        I::new("ix_permission_decisions_agent_id", &["agent_id"]),
        I::new(
            "ix_permission_decisions_approver_user_id",
            &["approver_user_id"],
        ),
        I::sql(
            "uq_permission_decision_active",
            true,
            "(agent_id, permission_key) WHERE deleted_at IS NULL",
        ),
    ],
};
