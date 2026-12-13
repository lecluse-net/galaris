use crate::core::dbadmin::model::{Column as C, Index as I, Model};

pub(super) const MODELS: &[&Model] = &[&TOPICS];

const TOPICS: Model = Model {
    table: "topics",
    columns: &[
        C::required("id", "uuid"),
        C::required("revision", "integer").default("'1'"),
        C::required("title", "varchar(500)"),
        C::required("description", "text").default("''"),
        C::required("keywords", "jsonb").default("'[]'::jsonb"),
        C::required("metadata", "jsonb").default("'{}'::jsonb"),
        C::optional("memory_item_id", "uuid"),
        C::required("created_at", "timestamptz").default("now()"),
        C::optional("created_by", "integer"),
        C::optional("updated_at", "timestamptz"),
        C::optional("updated_by", "integer"),
        C::optional("deleted_at", "timestamptz"),
        C::optional("deleted_by", "integer"),
    ],
    constraints: &["PRIMARY KEY (id)", "UNIQUE (memory_item_id)"],
    foreign_keys: &[
        "FOREIGN KEY (created_by) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (deleted_by) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (memory_item_id) REFERENCES memory_items (id) ON DELETE SET NULL",
        "FOREIGN KEY (updated_by) REFERENCES users (id) ON DELETE SET NULL",
    ],
    indexes: &[I::new("ix_topics_title", &["title"])],
};
