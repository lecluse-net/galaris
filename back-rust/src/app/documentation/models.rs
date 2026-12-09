use crate::core::dbadmin::model::{Column as C, Index as I, Model};

pub(super) const MODELS: &[&Model] = &[&DOCUMENTATION_PASSAGES];

const DOCUMENTATION_PASSAGES: Model = Model {
    table: "documentation_passages",
    columns: &[
        C::required("id", "bigserial"),
        C::required("fingerprint", "varchar(64)"),
        C::required("title", "text"),
        C::required("content", "text"),
        C::required("search_vector", "tsvector").generated("GENERATED ALWAYS AS (setweight(to_tsvector('simple'::regconfig, title), 'A') || setweight(to_tsvector('simple'::regconfig, content), 'B') || to_tsvector('french'::regconfig, title || ' ' || content) || to_tsvector('english'::regconfig, title || ' ' || content)) STORED"),
        C::optional("model_key", "varchar(64)"),
        C::optional("dimensions", "integer"),
        C::optional("embedding", "public.vector"),
        C::required("created_at", "timestamptz").default("now()"),
    ],
    constraints: &[
        "PRIMARY KEY (id)",
        "UNIQUE (fingerprint)",
    ],
    foreign_keys: &[],
    indexes: &[
        I::new("ix_documentation_passages_model", &["model_key", "dimensions"]),
        I::sql("ix_documentation_passages_search", false, "USING gin (search_vector)"),
    ],
};
