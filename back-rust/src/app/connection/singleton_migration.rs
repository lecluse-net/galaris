use crate::core::dbadmin::{
    module_actions::{ModuleAction, Phase, Requirement},
    schema_projection::RetireUnique,
};

pub(super) const LEGACY_UNIQUE: RetireUnique = RetireUnique {
    table: "connections",
    names: &["uq_connection_agent_tool", "uq_connection_agent_service"],
    legacy_keys: &[&["tool_id", "agent_id"], &["service_id", "agent_id"]],
    retained_keys: &[
        &["tool_id", "agent_id", "singleton_key"],
        &["service_id", "agent_id", "singleton_key"],
    ],
    unexpected: "Unexpected connection uniqueness definition",
    referenced: "Connection singleton migration refused: a foreign key depends on the legacy uniqueness",
};

pub(super) const MIGRATE_SINGLETON_UNIQUENESS: ModuleAction = ModuleAction {
    key: "app.connection.singleton_uniqueness",
    phase: Phase::BeforeExpand,
    checksum: "connection-singleton-uniqueness-v1",
    compatible_checksums: &[],
    once_per_checksum: false,
    required: true,
    contractions: &[],
    requires_schema: &[Requirement {
        table: "connections",
        column: None,
    }],
    predicate: |delta| {
        !delta.table_added("connections") && delta.column_added("connections", "singleton_key")
    },
    apply: |connection, _| {
        Box::pin(async move { LEGACY_UNIQUE.apply(connection).await.map(|_| ()) })
    },
    postcondition: |connection, _| {
        Box::pin(async move { Ok(LEGACY_UNIQUE.legacy_constraint(connection).await?.is_none()) })
    },
};
