use crate::core::dbadmin::model::{Column as C, Index as I, Model};

pub(super) const MODELS: &[&Model] = &[&VOICE_SESSIONS, &VOICE_TURN_DELETIONS];

const VOICE_SESSIONS: Model = Model {
    table: "voice_sessions",
    columns: &[
        C::required("id", "uuid"),
        C::required("revision", "integer").default("'1'"),
        C::required("messenger_room_id", "uuid"),
        C::optional("requester_user_id", "integer"),
        C::required("status", "varchar(20)").default("'ACTIVE'"),
        C::optional("teardown_error", "text"),
        C::required("next_sequence", "integer").default("'1'"),
        C::optional("error", "text"),
        C::required("started_at", "timestamptz"),
        C::optional("finished_at", "timestamptz"),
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
        "FOREIGN KEY (messenger_room_id) REFERENCES messenger_rooms (id) ON DELETE RESTRICT",
        "FOREIGN KEY (requester_user_id) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (updated_by) REFERENCES users (id) ON DELETE SET NULL",
    ],
    indexes: &[
        I::new(
            "ix_voice_sessions_messenger_room_id",
            &["messenger_room_id"],
        ),
        I::new(
            "ix_voice_sessions_requester_user_id",
            &["requester_user_id"],
        ),
        I::new("ix_voice_sessions_status", &["status"]),
    ],
};

const VOICE_TURN_DELETIONS: Model = Model {
    table: "voice_turn_deletions",
    columns: &[
        C::required("id", "uuid"),
        C::required("session_id", "uuid"),
        C::required("agent_id", "integer"),
        C::required("status", "varchar(20)"),
        C::required("requested_at", "timestamptz"),
        C::optional("completed_at", "timestamptz"),
        C::optional("last_error", "text"),
    ],
    constraints: &["PRIMARY KEY (id)"],
    foreign_keys: &[
        "FOREIGN KEY (agent_id) REFERENCES agents (id) ON DELETE RESTRICT",
        "FOREIGN KEY (session_id) REFERENCES voice_sessions (id) ON DELETE RESTRICT",
    ],
    indexes: &[
        I::new("ix_voice_turn_deletions_session_id", &["session_id"]),
        I::new("ix_voice_turn_deletions_status", &["status"]),
    ],
};
