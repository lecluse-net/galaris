use crate::core::dbadmin::model::{Column as C, Index as I, Model};

pub(super) const MODELS: &[&Model] = &[
    &DREAM_RECEIPTS,
    &DREAM_MONITORING,
];

const DREAM_MONITORING: Model = Model {
    table: "dream_monitoring",
    columns: &[
        C::required("id", "serial"),
        C::required("publisher", "uuid"),
        C::required("runtime", "jsonb"),
        C::required("published_at", "timestamptz"),
        C::required("pending_requested", "boolean").default("'false'"),
        C::optional("pending", "jsonb"),
        C::optional("pending_at", "timestamptz"),
    ],
    constraints: &[
        "CONSTRAINT ck_dream_monitoring_singleton CHECK (id = 1)",
        "PRIMARY KEY (id)",
    ],
    foreign_keys: &[],
    indexes: &[],
};

const DREAM_RECEIPTS: Model = Model {
    table: "dream_receipts",
    columns: &[
        C::required("id", "uuid"),
        C::required("mechanism_key", "varchar(100)"),
        C::required("subject_kind", "varchar(80)"),
        C::required("subject_id", "varchar(200)"),
        C::required("status", "varchar(20)").default("'running'"),
        C::required("attempts", "integer").default("'0'"),
        C::required("available_at", "timestamptz").default("now()"),
        C::optional("lease_token", "uuid"),
        C::optional("lease_owner", "varchar(200)"),
        C::optional("lease_expires_at", "timestamptz"),
        C::optional("prepared_payload", "jsonb"),
        C::required("result_count", "integer").default("'0'"),
        C::required("cost", "float").default("'0'"),
        C::optional("last_error", "text"),
        C::required("created_at", "timestamptz").default("now()"),
        C::required("updated_at", "timestamptz").default("now()"),
    ],
    constraints: &[
        "CONSTRAINT ck_dream_receipt_counts CHECK (attempts >= 0 AND result_count >= 0)",
        "CONSTRAINT ck_dream_receipt_status CHECK (status IN ('running', 'retry', 'success', 'error'))",
        "CONSTRAINT uq_dream_receipt_subject UNIQUE (mechanism_key, subject_kind, subject_id)",
        "PRIMARY KEY (id)",
        "UNIQUE (lease_token)",
    ],
    foreign_keys: &[],
    indexes: &[I::new(
        "ix_dream_receipt_claim",
        &["mechanism_key", "status", "available_at"],
    )],
};
