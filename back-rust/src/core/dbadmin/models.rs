use super::model::{Column as C, Index as I, Model};

pub const JOURNAL: &[&Model] = &[&RUN, &ISSUE, &ACTION, &REVISION];

pub const RUN: Model = Model {
    table: "dbadmin_runs",
    columns: &[
        C::required("id", "uuid"),
        C::required("mode", "varchar(20)"),
        C::required("verdict", "varchar(20)"),
        C::required("scope_fingerprint", "varchar(64)"),
        C::required("target_fingerprint", "varchar(64)"),
        C::required("started_at", "timestamptz"),
        C::required("finished_at", "timestamptz"),
        C::required("summary", "jsonb"),
        C::required("created_at", "timestamptz").default("now()"),
    ],
    constraints: &["PRIMARY KEY (id)"],
    foreign_keys: &[],
    indexes: &[
        I::new("ix_dbadmin_runs_mode", &["mode"]),
        I::new("ix_dbadmin_runs_verdict", &["verdict"]),
    ],
};

pub const ISSUE: Model = Model {
    table: "dbadmin_issues",
    columns: &[
        C::required("id", "serial"),
        C::required("run_id", "uuid").references("dbadmin_runs(id) ON DELETE CASCADE"),
        C::required("phase", "varchar(40)"),
        C::optional("object_name", "varchar(255)"),
        C::required("fatal", "boolean"),
        C::required("message", "text"),
        C::required("created_at", "timestamptz").default("now()"),
    ],
    constraints: &["PRIMARY KEY (id)"],
    foreign_keys: &[],
    indexes: &[
        I::new("ix_dbadmin_issues_run_id", &["run_id"]),
        I::new("ix_dbadmin_issues_run_fatal", &["run_id", "fatal"]),
    ],
};

pub const ACTION: Model = Model {
    table: "dbadmin_actions",
    columns: &[
        C::required("key", "varchar(200)"),
        C::required("phase", "varchar(40)"),
        C::required("checksum", "varchar(64)"),
        C::required("status", "varchar(30)"),
        C::required("attempts", "integer").default("0"),
        C::optional("last_error", "text"),
        C::optional("started_at", "timestamptz"),
        C::optional("finished_at", "timestamptz"),
        C::required("updated_at", "timestamptz").default("now()"),
    ],
    constraints: &["PRIMARY KEY (key)"],
    foreign_keys: &[],
    indexes: &[I::new("ix_dbadmin_actions_status", &["status"])],
};

pub const REVISION: Model = Model {
    table: "dbadmin_action_revisions",
    columns: &[
        C::required("id", "serial"),
        C::required("action_key", "varchar(200)")
            .references("dbadmin_actions(key) ON DELETE CASCADE"),
        C::required("checksum", "varchar(64)"),
        C::required("required", "boolean"),
    ],
    constraints: &["PRIMARY KEY (id)", "UNIQUE (action_key, checksum)"],
    foreign_keys: &[],
    indexes: &[],
};
