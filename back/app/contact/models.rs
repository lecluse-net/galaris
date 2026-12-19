use crate::core::dbadmin::model::{Column as C, Index as I, Model};

pub(super) const MODELS: &[&Model] = &[&CONTACT_DISCOVERY_JOBS, &ADDRESS_BOOK_CONTACTS];

const CONTACT_DISCOVERY_JOBS: Model = Model {
    table: "contact_discovery_jobs",
    columns: &[
        C::required("id", "uuid"),
        C::required("agent_id", "integer"),
        C::required("source_kind", "varchar(40)"),
        C::required("source_ref", "varchar(200)"),
        C::required("observation_key", "varchar(64)"),
        C::required("coordinate", "jsonb"),
        C::required("context", "jsonb"),
        C::required("status", "varchar(20)").default("'pending'"),
        C::required("attempts", "integer").default("'0'"),
        C::required("available_at", "timestamptz").default("now()"),
        C::optional("lease_token", "uuid"),
        C::optional("lease_expires_at", "timestamptz"),
        C::optional("prepared", "jsonb"),
        C::optional("contact_item_id", "uuid"),
        C::required("cost", "float").default("'0'"),
        C::optional("last_error", "text"),
        C::required("created_at", "timestamptz").default("now()"),
        C::optional("created_by", "integer"),
        C::optional("updated_at", "timestamptz"),
        C::optional("updated_by", "integer"),
        C::optional("deleted_at", "timestamptz"),
        C::optional("deleted_by", "integer"),
    ],
    constraints: &[
        "CONSTRAINT ck_contact_discovery_attempts CHECK (attempts >= 0)",
        "CONSTRAINT ck_contact_discovery_status CHECK (status IN ('pending','running','retry','success','ignored','unresolved','error'))",
        "CONSTRAINT uq_contact_discovery_observation UNIQUE (agent_id, observation_key)",
        "PRIMARY KEY (id)",
    ],
    foreign_keys: &[
        "FOREIGN KEY (agent_id) REFERENCES agents (id)",
        "FOREIGN KEY (contact_item_id) REFERENCES memory_items (id)",
        "FOREIGN KEY (created_by) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (deleted_by) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (updated_by) REFERENCES users (id) ON DELETE SET NULL",
    ],
    indexes: &[
        I::new("ix_contact_discovery_jobs_agent_id", &["agent_id"]),
        I::new(
            "ix_contact_discovery_jobs_contact_item_id",
            &["contact_item_id"],
        ),
        I::new("ix_contact_discovery_queue", &["status", "available_at"]),
    ],
};

const ADDRESS_BOOK_CONTACTS: Model = Model {
    table: "address_book_contacts",
    columns: &[
        C::required("id", "uuid"),
        C::required("connection_id", "integer"),
        C::required("display_name", "varchar(500)"),
        C::optional("email", "varchar(320)"),
        C::required("coordinates", "jsonb"),
        C::required("revision", "integer").default("1"),
    ],
    constraints: &[
        "PRIMARY KEY (id)",
        "CONSTRAINT ck_address_book_revision CHECK (revision > 0)",
    ],
    foreign_keys: &["FOREIGN KEY (connection_id) REFERENCES connections (id) ON DELETE RESTRICT"],
    indexes: &[I::new(
        "ix_address_book_contacts_connection_id",
        &["connection_id"],
    )],
};
