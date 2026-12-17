use crate::core::dbadmin::model::{Column as C, Index as I, Model};

pub(super) const MODELS: &[&Model] = &[
    &DREAM_RECEIPTS,
    &DREAM_MONITORING,
    &RULESETS,
    &EVENT_INSTANCES,
    &OCCURRENCES,
    &DELIVERIES,
];

const RULESETS: Model = Model {
    table: "dream_event_rulesets",
    columns: &[
        C::required("id", "integer"),
        C::required("rules", "jsonb"),
        C::optional("published_by", "integer"),
        C::required("published_at", "timestamptz").default("now()"),
    ],
    constraints: &["PRIMARY KEY (id)", "CHECK (id > 0)"],
    foreign_keys: &["FOREIGN KEY (published_by) REFERENCES users (id) ON DELETE SET NULL"],
    indexes: &[],
};

// Short-lived acknowledgements, including revision zero before first publication.
const EVENT_INSTANCES: Model = Model {
    table: "dream_event_instances",
    columns: &[
        C::required("id", "uuid"),
        C::required("revision", "integer"),
        C::required("expires_at", "timestamptz"),
    ],
    constraints: &["PRIMARY KEY (id)", "CHECK (revision >= 0)"],
    foreign_keys: &[],
    indexes: &[],
};

const OCCURRENCES: Model = Model {
    table: "dream_event_occurrences",
    columns: &[
        C::required("id", "uuid"),
        C::required("event_type", "varchar(80)"),
        C::required("source", "varchar(40)"),
        C::required("ruleset_id", "integer").references("dream_event_rulesets(id)"),
        C::optional("recipient_id", "integer"),
        C::optional("agent_id", "integer"),
        C::optional("resource_key", "uuid"),
        C::optional("resource_hash", "varchar(64)"),
        C::optional("connection_id", "integer"),
        C::optional("dream_receipt_id", "uuid"),
        C::required("created_at", "timestamptz").default("clock_timestamp()"),
    ],
    constraints: &[
        "PRIMARY KEY (id)",
        "CHECK (recipient_id IS NULL OR agent_id IS NULL)",
    ],
    foreign_keys: &[
        "FOREIGN KEY (recipient_id) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (agent_id) REFERENCES agents (id) ON DELETE SET NULL",
        "FOREIGN KEY (connection_id) REFERENCES connections (id) ON DELETE SET NULL",
        "FOREIGN KEY (dream_receipt_id) REFERENCES dream_receipts (id) ON DELETE SET NULL",
    ],
    indexes: &[
        I::new("ix_dream_events_created", &["created_at"]),
        I::sql(
            "ix_dream_events_receipt",
            false,
            "(dream_receipt_id) WHERE dream_receipt_id IS NOT NULL",
        ),
    ],
};

const DELIVERIES: Model = Model {
    table: "dream_event_deliveries",
    columns: &[
        C::required("id", "uuid"),
        C::required("occurrence_id", "uuid").references("dream_event_occurrences(id)"),
        C::required("rule_key", "varchar(80)"),
        C::required("action", "varchar(80)"),
        C::required("priority", "smallint"),
        C::required("status", "varchar(20)").default("'pending'"),
        C::required("attempts", "integer").default("0"),
        C::required("lease_expirations", "integer").default("0"),
        C::required("available_at", "timestamptz").default("now()"),
        C::required("created_at", "timestamptz").default("clock_timestamp()"),
        C::required("updated_at", "timestamptz").default("clock_timestamp()"),
        C::optional("lease_token", "uuid"),
        C::optional("lease_expires_at", "timestamptz"),
        C::optional("reason", "varchar(80)"),
    ],
    constraints: &[
        "PRIMARY KEY (id)",
        "UNIQUE (occurrence_id, rule_key, action)",
        "CHECK (priority BETWEEN 1 AND 3 AND attempts >= 0)",
        "CHECK (lease_expirations >= 0)",
        "CHECK (status IN ('pending','running','retry','success','skipped','error'))",
        "CHECK ((status='running') = (lease_token IS NOT NULL) AND (status='running') = (lease_expires_at IS NOT NULL))",
    ],
    foreign_keys: &[],
    indexes: &[
        I::new(
            "ix_dream_events_ready",
            &["status", "priority", "created_at", "id"],
        ),
        I::sql(
            "ix_dream_events_running",
            false,
            "(lease_expires_at) WHERE status='running'",
        ),
    ],
};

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
