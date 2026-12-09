use crate::core::dbadmin::model::{Column as C, Index as I, Model};

pub(super) const MODELS: &[&Model] = &[
    &PLUGIN_DEVELOPMENT_SAMPLES,
    &PLUGIN_EVENTS,
    &PLUGIN_RELEASES,
];

const PLUGIN_DEVELOPMENT_SAMPLES: Model = Model {
    table: "plugin_development_samples",
    columns: &[
        C::required("id", "serial"),
        C::required("code", "varchar(100)"),
        C::required("active", "boolean"),
    ],
    constraints: &["PRIMARY KEY (id)", "UNIQUE (code)"],
    foreign_keys: &[],
    indexes: &[],
};

const PLUGIN_EVENTS: Model = Model {
    table: "plugin_events",
    columns: &[
        C::required("id", "serial"),
        C::required("release_id", "integer"),
        C::optional("user_id", "integer"),
        C::required("operation", "varchar(16)"),
        C::required("occurred_at", "timestamptz").default("now()"),
        C::required("forced", "boolean"),
        C::optional("host_version", "text"),
        C::optional("host_revision", "varchar(64)"),
        C::optional("host_identity", "varchar(64)"),
    ],
    constraints: &["PRIMARY KEY (id)"],
    foreign_keys: &[
        "FOREIGN KEY (release_id) REFERENCES plugin_releases (id)",
        "FOREIGN KEY (user_id) REFERENCES users (id) ON DELETE SET NULL",
    ],
    indexes: &[I::new("ix_plugin_events_release_id", &["release_id"])],
};

const PLUGIN_RELEASES: Model = Model {
    table: "plugin_releases",
    columns: &[
        C::required("id", "serial"),
        C::required("code", "varchar(100)"),
        C::required("version", "varchar(32)"),
        C::required("signer", "varchar(64)"),
        C::required("digest", "varchar(64)"),
        C::required("manifest", "text"),
        C::required("presets", "text"),
        C::optional("archive", "bytea"),
        C::required("installed", "boolean"),
        C::required("revoked", "boolean").default("false"),
        C::required("active", "boolean"),
        C::optional("forced_host", "varchar(64)"),
    ],
    constraints: &[
        "CONSTRAINT uq_plugin_release_code_version UNIQUE (code, version)",
        "PRIMARY KEY (id)",
    ],
    foreign_keys: &[],
    indexes: &[I::sql(
        "ix_plugin_release_active",
        true,
        "(code) WHERE active",
    )],
};
