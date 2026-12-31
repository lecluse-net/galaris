use crate::core::dbadmin::model::{Column as C, Index as I, Model};

pub(super) const MODELS: &[&Model] = &[&LLM_DOCUMENT_ANALYSES];

const LLM_DOCUMENT_ANALYSES: Model = Model {
    table: "llm_document_analyses",
    columns: &[
        C::required("id", "uuid"),
        C::required("agent_id", "integer"),
        C::optional("work_id", "uuid"),
        C::optional("idempotency_key", "varchar(255)"),
        C::required("input", "jsonb"),
        C::required("checkpoint", "jsonb").default("'{}'::jsonb"),
        C::required("authority", "jsonb").default("'{}'::jsonb"),
        C::required("dispatch", "jsonb").default("'{}'::jsonb"),
        C::required("authorization_settled", "boolean").default("false"),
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
        "FOREIGN KEY (work_id) REFERENCES work (id) ON DELETE SET NULL",
    ],
    indexes: &[
        I::new("ix_llm_document_analyses_agent_id", &["agent_id"]),
        I::new(
            "ix_llm_document_analyses_lease_expires_at",
            &["lease_expires_at"],
        ),
        I::new("ix_llm_document_analyses_status", &["status"]),
        I::new("ix_llm_document_analyses_work_id", &["work_id"]),
    ],
};
