use crate::core::dbadmin::model::{Column as C, Index as I, Model};

pub(super) const MODELS: &[&Model] = &[
    &MAIL_INBOUND_RECEIPTS,
    &MAIL_OUTBOUND_DELIVERIES,
    &MAIL_PERSONAL_SUBMISSIONS,
    &MAIL_DRAFTS,
    &MAIL_PREFERENCES,
    &MAIL_LINKS,
    &MAIL_CACHE,
    &MAIL_SYNC,
];

// One schedule per visited inbox. Never retain credentials or a web token.
const MAIL_SYNC: Model = Model {
    table: "mail_sync_targets",
    columns: &[
        C::required("connection_id", "integer"),
        C::required("user_id", "integer"),
        C::optional("agent_id", "integer"),
        C::optional("role_id", "integer"),
        C::required("fingerprint", "bytea"),
        C::required("last_viewed", "timestamptz"),
        C::required("next_check", "timestamptz"),
        C::required("failures", "integer").default("0"),
    ],
    constraints: &["PRIMARY KEY (connection_id)"],
    foreign_keys: &[
        "FOREIGN KEY (connection_id) REFERENCES connections (id) ON DELETE CASCADE",
        "FOREIGN KEY (user_id) REFERENCES users (id) ON DELETE CASCADE",
        "FOREIGN KEY (agent_id) REFERENCES agents (id) ON DELETE CASCADE",
        "FOREIGN KEY (role_id) REFERENCES roles (id) ON DELETE CASCADE",
    ],
    indexes: &[I::new("ix_mail_sync_due", &["next_check"])],
};

// Each encrypted projection is disposable. A page includes its UIDVALIDITY,
// ordered message references, flags, previews and continuation cursor.
const MAIL_CACHE: Model = Model {
    table: "mail_cache_entries",
    columns: &[
        C::required("id", "uuid"),
        C::required("connection_id", "integer"),
        C::required("cache_key", "bytea"),
        C::optional("mailbox_key", "bytea"),
        C::required("kind", "text"),
        C::required("revision", "uuid"),
        C::optional("payload", "text"),
        C::required("updated_at", "timestamptz").default("now()"),
    ],
    constraints: &[
        "PRIMARY KEY (id)",
        "UNIQUE (connection_id, cache_key)",
        "CHECK (kind IN ('folders','counts','page','message'))",
    ],
    foreign_keys: &[
        "FOREIGN KEY (connection_id) REFERENCES connections (id) ON DELETE CASCADE",
    ],
    indexes: &[I::new("ix_mail_cache_updated", &["updated_at"])],
};

const MAIL_INBOUND_RECEIPTS: Model = Model {
    table: "mail_inbound_receipts",
    columns: &[
        C::required("id", "uuid"),
        C::optional("connection_id", "integer"),
        C::optional("agent_id", "integer"),
        C::required("agent_label", "varchar(255)"),
        C::required("message_ref", "varchar(2048)"),
        C::required("sender_address", "varchar(320)"),
        C::required("subject", "text"),
        C::required("summary", "jsonb"),
        C::optional("content", "jsonb"),
        C::required("known_contact", "boolean"),
        C::required("dispatch_requested", "boolean"),
        C::required("status", "varchar(32)"),
        C::optional("authorization_id", "uuid"),
        C::required("authorization_generation", "integer").default("0"),
        C::optional("configuration_fingerprint", "varchar(64)"),
        C::required("waiting_contexts", "jsonb"),
        C::optional("authorized_at", "timestamptz"),
        C::optional("admitted_at", "timestamptz"),
        C::optional("work_id", "uuid"),
        C::optional("read_at", "timestamptz"),
        C::optional("error", "varchar(255)"),
        C::required("created_at", "timestamptz").default("now()"),
        C::required("updated_at", "timestamptz").default("now()"),
    ],
    constraints: &[
        "CONSTRAINT ck_mail_inbound_status CHECK (status IN ('received', 'pending_approval', 'authorized', 'admitted', 'rejected', 'blocked', 'error'))",
        "CONSTRAINT uq_mail_inbound_connection_ref UNIQUE (connection_id, message_ref)",
        "PRIMARY KEY (id)",
    ],
    foreign_keys: &[
        "FOREIGN KEY (agent_id) REFERENCES agents (id) ON DELETE SET NULL",
        "FOREIGN KEY (authorization_id) REFERENCES service_action_authorizations (id) ON DELETE RESTRICT",
        "FOREIGN KEY (work_id) REFERENCES work (id) ON DELETE SET NULL",
        "FOREIGN KEY (connection_id) REFERENCES connections (id) ON DELETE SET NULL",
    ],
    indexes: &[
        I::new("ix_mail_inbound_agent_created", &["agent_id", "created_at"]),
        I::new("ix_mail_inbound_work", &["work_id"]),
        I::new("ix_mail_inbound_receipts_agent_id", &["agent_id"]),
        I::new(
            "ix_mail_inbound_receipts_authorization_id",
            &["authorization_id"],
        ),
        I::new("ix_mail_inbound_receipts_connection_id", &["connection_id"]),
    ],
};

const MAIL_OUTBOUND_DELIVERIES: Model = Model {
    table: "mail_outbound_deliveries",
    columns: &[
        C::required("id", "uuid"),
        C::optional("connection_id", "integer"),
        C::optional("agent_id", "integer"),
        C::required("agent_label", "varchar(255)").default("''"),
        C::required("sender_address", "varchar(320)").default("''"),
        C::required("delivery_kind", "varchar(16)").default("'send'"),
        C::required("to_addresses", "jsonb").default("'[]'::jsonb"),
        C::required("cc_addresses", "jsonb").default("'[]'::jsonb"),
        C::required("bcc_addresses", "jsonb").default("'[]'::jsonb"),
        C::required("subject", "text").default("''"),
        C::required("body", "text").default("''"),
        C::optional("html_body", "text"),
        C::required("attachment_metadata", "jsonb").default("'[]'::jsonb"),
        C::optional("raw_message", "bytea"),
        C::required("idempotency_key", "varchar(128)"),
        C::required("payload_fingerprint", "varchar(64)"),
        C::optional("mcp_recovery_binding", "varchar(64)"),
        C::required("rfc_message_id", "varchar(255)"),
        C::required("ai_disclosure_version", "varchar(32)"),
        C::required("status", "varchar(32)"),
        C::required("approval_required", "boolean").default("'false'"),
        C::optional("authorization_id", "uuid"),
        C::optional("approver_user_id", "integer"),
        C::optional("reviewed_by_user_id", "integer"),
        C::optional("reviewed_at", "timestamptz"),
        C::optional("approval_notified_at", "timestamptz"),
        C::optional("approval_notification_after", "timestamptz"),
        C::optional("rejection_reason", "text"),
        C::optional("smtp_response_code", "integer"),
        C::required("accepted_recipients", "integer"),
        C::required("rejected_recipients", "integer"),
        C::optional("sent_at", "timestamptz"),
        C::required("created_at", "timestamptz").default("now()"),
        C::required("updated_at", "timestamptz").default("now()"),
    ],
    constraints: &[
        "CONSTRAINT ck_mail_delivery_kind CHECK (delivery_kind IN ('send', 'reply', 'forward'))",
        "CONSTRAINT ck_mail_delivery_recipient_counts CHECK (accepted_recipients >= 0 AND rejected_recipients >= 0)",
        "CONSTRAINT ck_mail_delivery_status CHECK (status IN ('pending_approval', 'claimed', 'submitting', 'sent', 'rejected', 'uncertain', 'error'))",
        "CONSTRAINT uq_mail_delivery_connection_idempotency UNIQUE (connection_id, idempotency_key)",
        "PRIMARY KEY (id)",
    ],
    foreign_keys: &[
        "FOREIGN KEY (agent_id) REFERENCES agents (id) ON DELETE SET NULL",
        "FOREIGN KEY (approver_user_id) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (authorization_id) REFERENCES service_action_authorizations (id) ON DELETE RESTRICT",
        "FOREIGN KEY (connection_id) REFERENCES connections (id) ON DELETE SET NULL",
        "FOREIGN KEY (reviewed_by_user_id) REFERENCES users (id) ON DELETE SET NULL",
    ],
    indexes: &[
        I::new(
            "ix_mail_delivery_agent_created",
            &["agent_id", "created_at"],
        ),
        I::new(
            "ix_mail_delivery_approver_pending",
            &["approver_user_id", "status", "created_at"],
        ),
        I::new("ix_mail_delivery_status_updated", &["status", "updated_at"]),
        I::new("ix_mail_outbound_deliveries_agent_id", &["agent_id"]),
        I::new(
            "ix_mail_outbound_deliveries_approver_user_id",
            &["approver_user_id"],
        ),
        I::new(
            "ix_mail_outbound_deliveries_authorization_id",
            &["authorization_id"],
        ),
        I::new(
            "ix_mail_outbound_deliveries_connection_id",
            &["connection_id"],
        ),
        I::new(
            "ix_mail_outbound_deliveries_reviewed_by_user_id",
            &["reviewed_by_user_id"],
        ),
    ],
};

// Keep human receipts separate from the agent administration journal.
// Deleting the connection also removes its receipts. No MIME or recipient is stored.
const MAIL_PERSONAL_SUBMISSIONS: Model = Model {
    table: "mail_personal_submissions",
    columns: &[
        C::required("id", "uuid"),
        C::required("connection_id", "integer"),
        C::required("idempotency_key", "varchar(128)"),
        C::required("fingerprint", "varchar(64)"),
        C::required("result", "jsonb"),
        C::required("created_at", "timestamptz").default("now()"),
    ],
    constraints: &[
        "PRIMARY KEY (id)",
        "UNIQUE (connection_id, idempotency_key)",
    ],
    foreign_keys: &["FOREIGN KEY (connection_id) REFERENCES connections (id) ON DELETE CASCADE"],
    indexes: &[],
};

const MAIL_DRAFTS: Model = Model {
    table: "mail_drafts",
    columns: &[
        C::required("id", "uuid"),
        C::required("connection_id", "integer"),
        C::required("user_id", "integer"),
        C::required("revision", "integer"),
        C::required("preview", "text"),
        C::required("payload", "text"),
        C::optional("send_at", "timestamptz"),
        C::optional("scheduled_envelope", "text"),
        C::optional("send_state", "varchar(16)"),
        C::required("updated_at", "timestamptz").default("now()"),
    ],
    constraints: &[
        "PRIMARY KEY (id)",
        "CONSTRAINT ck_mail_drafts_revision CHECK (revision > 0)",
    ],
    foreign_keys: &[
        "FOREIGN KEY (connection_id) REFERENCES connections (id) ON DELETE CASCADE",
        "FOREIGN KEY (user_id) REFERENCES users (id) ON DELETE CASCADE",
    ],
    indexes: &[
        I::new(
            "ix_mail_drafts_connection_writer",
            &["connection_id", "user_id", "updated_at"],
        ),
        I::new("ix_mail_drafts_due", &["send_at"]),
        I::new("ix_mail_drafts_user", &["user_id"]),
    ],
};

const MAIL_PREFERENCES: Model = Model {
    table: "mail_preferences",
    columns: &[
        C::required("id","uuid"),
        C::required("user_id","integer"),
        C::required("connection_id","integer"),
        C::required("revision","integer"),
        C::required("payload","text"),
    ],
    constraints: &["PRIMARY KEY (id)", "UNIQUE (connection_id, user_id)"],
    foreign_keys: &[
        "FOREIGN KEY (connection_id) REFERENCES connections (id) ON DELETE CASCADE",
        "FOREIGN KEY (user_id) REFERENCES users (id) ON DELETE CASCADE",
    ],
    indexes: &[I::new("ix_mail_preferences_user", &["user_id"])],
};

const MAIL_LINKS: Model = Model {
    table: "mail_activity_links",
    columns: &[
        C::required("id","uuid"),
        C::required("user_id","integer"),
        C::required("connection_id","integer"),
        C::required("message_ref","varchar(2048)"),
        C::optional("work_id","uuid"),
        C::optional("run_id","uuid"),
    ],
    constraints: &["PRIMARY KEY (id)", "CHECK (num_nonnulls(work_id,run_id)=1)",
        "UNIQUE (connection_id,user_id,message_ref,work_id)", "UNIQUE (connection_id,user_id,message_ref,run_id)"],
    foreign_keys: &[
        "FOREIGN KEY (connection_id) REFERENCES connections (id) ON DELETE CASCADE",
        "FOREIGN KEY (user_id) REFERENCES users (id) ON DELETE CASCADE",
        "FOREIGN KEY (work_id) REFERENCES work (id) ON DELETE CASCADE",
        "FOREIGN KEY (run_id) REFERENCES process_runs (id) ON DELETE CASCADE",
    ],
    indexes: &[I::new("ix_mail_activity_user",&["user_id"]), I::new("ix_mail_activity_work",&["work_id"]),
        I::new("ix_mail_activity_run",&["run_id"])],
};
