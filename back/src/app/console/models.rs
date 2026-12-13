use crate::core::dbadmin::model::{Column as C, Model};

pub(super) const MODELS: &[&Model] = &[&CONSOLE_EXEC_CREDENTIALS];

const CONSOLE_EXEC_CREDENTIALS: Model = Model {
    table: "console_exec_credentials",
    columns: &[
        C::required("id", "uuid"),
        C::required("connection_id", "integer"),
        C::required("connection_scope", "varchar(64)"),
        C::required("phase", "varchar(8)"),
        C::required("encrypted_signing_key", "text"),
    ],
    constraints: &[
        "CONSTRAINT ck_console_exec_credential_phase CHECK (phase IN ('staged', 'active'))",
        "CONSTRAINT uq_console_exec_credential_phase UNIQUE (connection_id, phase)",
        "PRIMARY KEY (id)",
    ],
    foreign_keys: &["FOREIGN KEY (connection_id) REFERENCES connections (id) ON DELETE CASCADE"],
    indexes: &[],
};
