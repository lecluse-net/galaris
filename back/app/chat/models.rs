use crate::core::dbadmin::model::{Column as C, Index as I, Model};

pub(super) const MODELS: &[&Model] = &[
    &CHAT_DESKTOP_SCREEN_REQUESTS,
    &CHAT_DESKTOP_SCREEN_SESSIONS,
    &CHAT_DOCUMENT_CONVERSATIONS,
    &CHAT_DRAFT_FILES,
    &CHAT_DRAFTS,
    &CHAT_EMOJI_USAGES,
    &CHAT_PUSH_DELIVERIES,
    &CHAT_PUSH_SUBSCRIPTIONS,
];

const CHAT_DESKTOP_SCREEN_REQUESTS: Model = Model {
    table: "chat_desktop_screen_requests",
    columns: &[
        C::required("id", "uuid"),
        C::required("session_id", "uuid"),
        C::required("round_id", "uuid"),
        C::required("room_id", "uuid"),
        C::required("agent_label", "varchar(255)"),
        C::required("reason", "varchar(400)"),
        C::required("expires_at", "timestamptz"),
        C::optional("claimed_at", "timestamptz"),
        C::optional("outcome", "varchar(20)"),
        C::optional("image_ciphertext", "text"),
    ],
    constraints: &["PRIMARY KEY (id)"],
    foreign_keys: &[
        "FOREIGN KEY (room_id) REFERENCES messenger_rooms (id) ON DELETE CASCADE",
        "FOREIGN KEY (round_id) REFERENCES conversation_rounds (id) ON DELETE CASCADE",
        "FOREIGN KEY (session_id) REFERENCES chat_desktop_screen_sessions (id) ON DELETE CASCADE",
    ],
    indexes: &[
        I::new(
            "ix_chat_desktop_screen_requests_expires_at",
            &["expires_at"],
        ),
        I::new("ix_chat_desktop_screen_requests_room_id", &["room_id"]),
        I::new("ix_chat_desktop_screen_requests_round_id", &["round_id"]),
        I::new(
            "ix_chat_desktop_screen_requests_session_id",
            &["session_id"],
        ),
    ],
};

const CHAT_DESKTOP_SCREEN_SESSIONS: Model = Model {
    table: "chat_desktop_screen_sessions",
    columns: &[
        C::required("id", "uuid"),
        C::required("user_id", "integer"),
        C::required("web_family", "varchar(36)"),
        C::optional("control_binding", "varchar(64)"),
        C::required("expires_at", "timestamptz"),
    ],
    constraints: &["PRIMARY KEY (id)"],
    foreign_keys: &["FOREIGN KEY (user_id) REFERENCES users (id) ON DELETE CASCADE"],
    indexes: &[
        I::new(
            "ix_chat_desktop_screen_sessions_expires_at",
            &["expires_at"],
        ),
        I::new("ix_chat_desktop_screen_sessions_user_id", &["user_id"]),
    ],
};

const CHAT_DOCUMENT_CONVERSATIONS: Model = Model {
    table: "chat_document_conversations",
    columns: &[
        C::required("id", "serial"),
        C::optional("document_id", "uuid"),
        C::optional("object_uri", "varchar(512)"),
        C::required("user_id", "integer"),
        C::optional("room_id", "uuid"),
    ],
    constraints: &[
        "CONSTRAINT ck_chat_conversation_object CHECK (num_nonnulls(document_id,object_uri)=1)",
        "CONSTRAINT uq_chat_object_conversation_user UNIQUE (object_uri, user_id)",
        "CONSTRAINT uq_chat_document_conversation_user UNIQUE (document_id, user_id)",
        "PRIMARY KEY (id)",
    ],
    foreign_keys: &[
        "FOREIGN KEY (document_id) REFERENCES documents (id) ON DELETE CASCADE",
        "FOREIGN KEY (room_id) REFERENCES messenger_rooms (id) ON DELETE CASCADE",
        "FOREIGN KEY (user_id) REFERENCES users (id) ON DELETE CASCADE",
    ],
    indexes: &[
        I::new(
            "ix_chat_document_conversations_document_id",
            &["document_id"],
        ),
        I::new("ix_chat_document_conversations_room_id", &["room_id"]),
        I::new("ix_chat_document_conversations_user_id", &["user_id"]),
    ],
};

const CHAT_DRAFT_FILES: Model = Model {
    table: "chat_draft_files",
    columns: &[
        C::required("id", "uuid"),
        C::required("user_id", "integer"),
        C::required("room_id", "uuid"),
        C::required("session_key", "varchar(36)").default("''"),
        C::required("file_id", "uuid"),
    ],
    constraints: &["PRIMARY KEY (id)"],
    foreign_keys: &[
        "FOREIGN KEY (file_id) REFERENCES files (id)",
        "FOREIGN KEY (room_id) REFERENCES messenger_rooms (id) ON DELETE CASCADE",
        "FOREIGN KEY (user_id) REFERENCES users (id) ON DELETE CASCADE",
    ],
    indexes: &[
        I::new("ix_chat_draft_files_file_id", &["file_id"]),
        I::new("ix_chat_draft_files_room_id", &["room_id"]),
        I::new("ix_chat_draft_files_user_id", &["user_id"]),
    ],
};

const CHAT_DRAFTS: Model = Model {
    table: "chat_drafts",
    columns: &[
        C::required("id", "serial"),
        C::required("user_id", "integer"),
        C::required("room_id", "uuid"),
        C::required("session_key", "varchar(36)").default("''"),
        C::required("revision", "integer"),
        C::optional("mutation_key", "uuid"),
        C::optional("last_sent_key", "uuid"),
        C::required("payload", "text"),
    ],
    constraints: &[
        "CONSTRAINT uq_chat_draft_user_room_session UNIQUE (user_id, room_id, session_key)",
        "PRIMARY KEY (id)",
    ],
    foreign_keys: &[
        "FOREIGN KEY (room_id) REFERENCES messenger_rooms (id) ON DELETE CASCADE",
        "FOREIGN KEY (user_id) REFERENCES users (id) ON DELETE CASCADE",
    ],
    indexes: &[
        I::new("ix_chat_drafts_room_id", &["room_id"]),
        I::new("ix_chat_drafts_user_id", &["user_id"]),
    ],
};

const CHAT_EMOJI_USAGES: Model = Model {
    table: "chat_emoji_usages",
    columns: &[
        C::required("id", "serial"),
        C::required("user_id", "integer"),
        C::required("emoji", "varchar(64)"),
        C::required("usage_count", "integer").default("'1'"),
        C::required("last_used_at", "timestamptz").default("now()"),
    ],
    constraints: &[
        "CONSTRAINT ck_chat_emoji_usage_positive_count CHECK (usage_count > 0)",
        "CONSTRAINT uq_chat_emoji_usage_user_emoji UNIQUE (user_id, emoji)",
        "PRIMARY KEY (id)",
    ],
    foreign_keys: &["FOREIGN KEY (user_id) REFERENCES users (id) ON DELETE CASCADE"],
    indexes: &[I::new("ix_chat_emoji_usages_user_id", &["user_id"])],
};

const CHAT_PUSH_DELIVERIES: Model = Model {
    table: "chat_push_deliveries",
    columns: &[
        C::required("id", "uuid"),
        C::required("subscription_id", "uuid"),
        C::required("user_id", "integer"),
        C::required("message_id", "uuid"),
        C::required("room_id", "uuid"),
        C::required("status", "varchar(20)").default("'pending'"),
        C::required("attempts", "integer").default("'0'"),
        C::required("available_at", "timestamptz").default("now()"),
        C::optional("locked_at", "timestamptz"),
        C::optional("delivered_at", "timestamptz"),
        C::optional("last_error", "text"),
        C::required("created_at", "timestamptz").default("now()"),
    ],
    constraints: &[
        "CONSTRAINT ck_chat_push_delivery_status CHECK (status IN ('pending', 'sending', 'sent', 'cancelled', 'failed'))",
        "CONSTRAINT uq_chat_push_delivery_subscription_message UNIQUE (subscription_id, message_id)",
        "PRIMARY KEY (id)",
    ],
    foreign_keys: &[
        "FOREIGN KEY (message_id) REFERENCES messenger_messages (id) ON DELETE CASCADE",
        "FOREIGN KEY (room_id) REFERENCES messenger_rooms (id) ON DELETE CASCADE",
        "FOREIGN KEY (subscription_id) REFERENCES chat_push_subscriptions (id) ON DELETE CASCADE",
        "FOREIGN KEY (user_id) REFERENCES users (id) ON DELETE CASCADE",
    ],
    indexes: &[
        I::new("ix_chat_push_deliveries_available_at", &["available_at"]),
        I::new("ix_chat_push_deliveries_message_id", &["message_id"]),
        I::new("ix_chat_push_deliveries_room_id", &["room_id"]),
        I::new("ix_chat_push_deliveries_status", &["status"]),
        I::new(
            "ix_chat_push_deliveries_subscription_id",
            &["subscription_id"],
        ),
        I::new("ix_chat_push_deliveries_user_id", &["user_id"]),
    ],
};

const CHAT_PUSH_SUBSCRIPTIONS: Model = Model {
    table: "chat_push_subscriptions",
    columns: &[
        C::required("id", "uuid"),
        C::required("user_id", "integer"),
        C::required("endpoint_hash", "varchar(64)"),
        C::required("endpoint_encrypted", "text"),
        C::required("p256dh_encrypted", "text"),
        C::required("auth_encrypted", "text"),
        C::optional("expiration_time", "timestamptz"),
        C::required("enabled", "boolean").default("'true'"),
        C::required("failure_count", "integer").default("'0'"),
        C::required("created_at", "timestamptz").default("now()"),
        C::required("updated_at", "timestamptz").default("now()"),
        C::optional("last_success_at", "timestamptz"),
        C::optional("last_failure_at", "timestamptz"),
    ],
    constraints: &["PRIMARY KEY (id)"],
    foreign_keys: &["FOREIGN KEY (user_id) REFERENCES users (id) ON DELETE CASCADE"],
    indexes: &[
        I::new("ix_chat_push_subscriptions_enabled", &["enabled"]),
        I::unique(
            "ix_chat_push_subscriptions_endpoint_hash",
            &["endpoint_hash"],
        ),
        I::new("ix_chat_push_subscriptions_user_id", &["user_id"]),
    ],
};
