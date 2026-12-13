use crate::core::dbadmin::model::{Column as C, Index as I, Model};

pub(super) const MODELS: &[&Model] = &[&FILE_ALIASES, &FILE_DERIVATIVES, &FILE_STORES, &FILES];

const FILE_ALIASES: Model = Model {
    table: "file_aliases",
    columns: &[
        C::required("id", "uuid"),
        C::required("uri", "text"),
        C::required("file_id", "uuid"),
    ],
    constraints: &["PRIMARY KEY (id)", "UNIQUE (uri)"],
    foreign_keys: &["FOREIGN KEY (file_id) REFERENCES files (id)"],
    indexes: &[I::new("ix_file_aliases_file_id", &["file_id"])],
};

const FILE_DERIVATIVES: Model = Model {
    table: "file_derivatives",
    columns: &[
        C::required("id", "uuid"),
        C::required("file_id", "uuid"),
        C::required("namespace", "varchar(80)"),
        C::required("fingerprint", "varchar(64)"),
        C::required("payload", "jsonb"),
    ],
    constraints: &["PRIMARY KEY (id)", "UNIQUE (file_id, namespace)"],
    foreign_keys: &["FOREIGN KEY (file_id) REFERENCES files (id) ON DELETE CASCADE"],
    indexes: &[I::new("ix_file_derivatives_file_id", &["file_id"])],
};

const FILE_STORES: Model = Model {
    table: "file_stores",
    columns: &[
        C::required("id", "uuid"),
        C::required("code", "varchar(80)"),
    ],
    constraints: &["PRIMARY KEY (id)", "UNIQUE (code)"],
    foreign_keys: &[],
    indexes: &[],
};

const FILES: Model = Model {
    table: "files",
    columns: &[
        C::required("id", "uuid"),
        C::required("name", "varchar(512)"),
        C::optional("original_name", "varchar(512)"),
        C::required("media_type", "varchar(255)"),
        C::required("size_bytes", "bigint"),
        C::required("sha256", "varchar(64)"),
        C::required("backend", "varchar(80)"),
        C::required("storage_key", "varchar(1024)"),
        C::optional("purged_at", "timestamptz"),
        C::required("created_at", "timestamptz").default("now()"),
        C::optional("created_by", "integer"),
        C::optional("updated_at", "timestamptz"),
        C::optional("updated_by", "integer"),
        C::optional("deleted_at", "timestamptz"),
        C::optional("deleted_by", "integer"),
    ],
    constraints: &[
        "CONSTRAINT ck_files_purged CHECK (purged_at IS NULL OR deleted_at IS NOT NULL)",
        "CONSTRAINT ck_files_size CHECK (size_bytes >= 0)",
        "PRIMARY KEY (id)",
        "UNIQUE (backend, storage_key)",
    ],
    foreign_keys: &[
        "FOREIGN KEY (created_by) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (deleted_by) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (updated_by) REFERENCES users (id) ON DELETE SET NULL",
    ],
    indexes: &[I::sql(
        "ix_files_pending_purge",
        false,
        "(id) WHERE deleted_at IS NOT NULL AND purged_at IS NULL",
    )],
};
