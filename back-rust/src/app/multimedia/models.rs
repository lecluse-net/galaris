use crate::core::dbadmin::model::{Column as C, Index as I, Model};

pub(super) const MODELS: &[&Model] = &[
    &MULTIMEDIA_DELIVERY_RESOLUTIONS,
    &MULTIMEDIA_GENERATIONS,
    &MULTIMEDIA_OUTPUT_RECEIPTS,
];

const MULTIMEDIA_DELIVERY_RESOLUTIONS: Model = Model {
    table: "multimedia_delivery_resolutions",
    columns: &[
        C::required("id", "uuid"),
        C::required("receipt_id", "uuid"),
        C::optional("actor_user_id", "integer"),
        C::required("attempt_number", "integer"),
        C::required("decision", "varchar(30)"),
        C::required("evidence", "varchar(4000)"),
        C::optional("uri", "varchar(2048)"),
        C::required("created_at", "timestamptz").default("now()"),
    ],
    constraints: &["PRIMARY KEY (id)", "UNIQUE (receipt_id, attempt_number)"],
    foreign_keys: &[
        "FOREIGN KEY (actor_user_id) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (receipt_id) REFERENCES multimedia_output_receipts (id) ON DELETE CASCADE",
    ],
    indexes: &[],
};

const MULTIMEDIA_GENERATIONS: Model = Model {
    table: "multimedia_generations",
    columns: &[
        C::required("id", "uuid"),
        C::required("agent_id", "integer"),
        C::optional("task_id", "uuid"),
        C::optional("idempotency_key", "varchar(320)"),
        C::required("input", "jsonb"),
        C::required("checkpoint", "jsonb").default("'{}'::jsonb"),
        C::required("dispatch", "jsonb").default("'{}'::jsonb"),
        C::required("authority", "jsonb").default("'{}'::jsonb"),
        C::required("authorization_settled", "boolean").default("false"),
        C::required("callback_token", "varchar(64)"),
        C::required("status", "varchar(20)"),
        C::optional("output", "jsonb"),
        C::optional("error", "jsonb"),
        C::optional("lease_token", "uuid"),
        C::optional("lease_expires_at", "timestamptz"),
        C::required("created_at", "timestamptz"),
        C::required("updated_at", "timestamptz"),
    ],
    constraints: &["PRIMARY KEY (id)", "UNIQUE (agent_id, idempotency_key)"],
    foreign_keys: &[
        "FOREIGN KEY (agent_id) REFERENCES agents (id)",
        "FOREIGN KEY (task_id) REFERENCES tasks (id) ON DELETE SET NULL",
    ],
    indexes: &[
        I::new("ix_multimedia_generations_agent_id", &["agent_id"]),
        I::new(
            "ix_multimedia_generations_lease_expires_at",
            &["lease_expires_at"],
        ),
        I::new("ix_multimedia_generations_status", &["status"]),
        I::new("ix_multimedia_generations_task_id", &["task_id"]),
    ],
};

const MULTIMEDIA_OUTPUT_RECEIPTS: Model = Model {
    table: "multimedia_output_receipts",
    columns: &[
        C::required("id", "uuid"),
        C::required("generation_id", "uuid"),
        C::required("ordinal", "integer"),
        C::required("external_id", "varchar(255)"),
        C::required("media_type", "varchar(100)"),
        C::optional("content", "bytea"),
        C::required("delivery_started", "boolean"),
        C::optional("uri", "varchar(2048)"),
        C::required("delivery_attempts", "integer").default("'0'"),
        C::optional("delivery_lease_until", "timestamptz"),
    ],
    constraints: &["PRIMARY KEY (id)", "UNIQUE (generation_id, ordinal)"],
    foreign_keys: &[
        "FOREIGN KEY (generation_id) REFERENCES multimedia_generations (id) ON DELETE CASCADE",
    ],
    indexes: &[I::new(
        "ix_multimedia_output_receipts_generation_id",
        &["generation_id"],
    )],
};
