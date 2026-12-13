use sqlx::PgConnection;

use crate::core::dbadmin::{
    DbAdminError,
    module_actions::{ModuleAction, Phase, Requirement, TransitionSet},
};

const CHECKSUM: &str = "preserve-equivalent-document-role-capabilities-v1";
const LEGACY_CAPABILITIES: &[(&str, &str)] = &[
    ("MEMORY_ACCESS", "DOCUMENT_ACCESS"),
    ("MEMORY_EDIT", "DOCUMENT_EDIT"),
    ("MEMORY_ADMIN", "DOCUMENT_ADMIN"),
    ("MEMORY_ASSIGN_ALL_USERS", "DOCUMENT_ASSIGN_ALL_USERS"),
];

pub(super) const PRESERVE: ModuleAction = ModuleAction {
    key: "app.document.role_capabilities_preserve",
    phase: Phase::BeforeExpand,
    checksum: CHECKSUM,
    compatible_checksums: &[],
    once_per_checksum: true,
    required: true,
    contractions: &[],
    requires_schema: &[],
    predicate: needs_independence,
    apply: |connection, delta| Box::pin(preserve(connection, delta)),
    postcondition: |connection, _| Box::pin(preserved(connection)),
};

pub(super) const RESTORE: ModuleAction = ModuleAction {
    key: "app.document.role_capabilities_restore",
    phase: Phase::AfterDataset,
    checksum: CHECKSUM,
    compatible_checksums: &[],
    once_per_checksum: true,
    required: true,
    contractions: &[],
    requires_schema: &[
        Requirement {
            table: "roles",
            column: Some("id"),
        },
        Requirement {
            table: "privileges",
            column: Some("id"),
        },
        Requirement {
            table: "privileges",
            column: Some("code"),
        },
        Requirement {
            table: "role_privileges",
            column: Some("role_id"),
        },
        Requirement {
            table: "role_privileges",
            column: Some("privilege_id"),
        },
    ],
    predicate: needs_independence,
    apply: |connection, _| Box::pin(restore(connection)),
    postcondition: |connection, _| Box::pin(restored(connection)),
};

fn needs_independence(delta: &TransitionSet<'_>) -> bool {
    delta.column_removed("memory_items", "share_id")
        || delta.table_added("documents")
        || delta.column_added("documents", "owner_agent_id")
        || delta.table_added("document_urls")
}

async fn preserved(connection: &mut PgConnection) -> Result<bool, DbAdminError> {
    let kind: Option<String> = sqlx::query_scalar(
        "SELECT relkind::text FROM pg_catalog.pg_class WHERE oid =
            pg_catalog.to_regclass('galaris_migration.document_role_capabilities')",
    )
    .fetch_optional(connection)
    .await?;
    match kind.as_deref() {
        None => Ok(false),
        Some("r") => Ok(true),
        _ => Err(DbAdminError::Message(
            "The Document role capability archive must be a table",
        )),
    }
}

async fn preserve(
    connection: &mut PgConnection,
    delta: &TransitionSet<'_>,
) -> Result<(), DbAdminError> {
    let (roles, privileges, grants): (bool, bool, bool) = sqlx::query_as(
        "SELECT pg_catalog.to_regclass('public.roles') IS NOT NULL,
                pg_catalog.to_regclass('public.privileges') IS NOT NULL,
                pg_catalog.to_regclass('public.role_privileges') IS NOT NULL",
    )
    .fetch_one(&mut *connection)
    .await?;
    let fresh_install = !roles
        && !privileges
        && !grants
        && delta.table_added("users")
        && delta.table_added("documents")
        && delta.table_added("memory_items");
    if !(fresh_install || roles && privileges && grants) {
        return Err(DbAdminError::Message(
            "Document role capability preservation requires a complete legacy authorization schema",
        ));
    }
    sqlx::query("CREATE SCHEMA IF NOT EXISTS galaris_migration")
        .execute(&mut *connection)
        .await?;
    sqlx::query(
        "CREATE TABLE galaris_migration.document_role_capabilities (
             role_id integer NOT NULL,
             code text NOT NULL,
             PRIMARY KEY (role_id, code)
         )",
    )
    .execute(&mut *connection)
    .await?;
    if fresh_install {
        return Ok(());
    }

    // Keep the captured roles and grants stable through the target dataset and restore.
    sqlx::query(
        "LOCK TABLE public.roles, public.privileges, public.role_privileges
            IN SHARE ROW EXCLUSIVE MODE",
    )
    .execute(&mut *connection)
    .await?;
    let (sources, targets): (Vec<_>, Vec<_>) = LEGACY_CAPABILITIES.iter().copied().unzip();
    sqlx::query(
        "INSERT INTO galaris_migration.document_role_capabilities (role_id, code)
         SELECT rp.role_id, mapping.target
         FROM public.role_privileges rp
         JOIN public.privileges p ON p.id = rp.privilege_id
         JOIN unnest($1::text[], $2::text[]) AS mapping(source, target) ON mapping.source = p.code
         ON CONFLICT DO NOTHING",
    )
    .bind(sources)
    .bind(targets)
    .execute(connection)
    .await?;
    Ok(())
}

async fn restored(connection: &mut PgConnection) -> Result<bool, DbAdminError> {
    if !preserved(connection).await? {
        return Err(DbAdminError::Message(
            "The Document role capability archive is missing",
        ));
    }
    let targets: Vec<_> = LEGACY_CAPABILITIES.iter().map(|(_, code)| *code).collect();
    let (invalid_codes, missing_codes, missing_grants): (bool, bool, bool) = sqlx::query_as(
        "SELECT coalesce(bool_or(old.role_id IS NULL OR old.code IS NULL OR old.code <> ALL($1::text[])), false),
                coalesce(bool_or(r.id IS NOT NULL AND p.id IS NULL), false),
                coalesce(bool_or(r.id IS NOT NULL AND rp.role_id IS NULL), false)
         FROM galaris_migration.document_role_capabilities old
         LEFT JOIN public.roles r ON r.id = old.role_id
         LEFT JOIN public.privileges p ON p.code = old.code
         LEFT JOIN public.role_privileges rp ON rp.role_id = r.id AND rp.privilege_id = p.id",
    )
    .bind(targets)
    .fetch_one(connection)
    .await?;
    if invalid_codes || missing_codes {
        return Err(DbAdminError::Message(
            "Document role capability restoration requires a valid archive and target catalogue",
        ));
    }
    Ok(!missing_grants)
}

async fn restore(connection: &mut PgConnection) -> Result<(), DbAdminError> {
    let targets: Vec<_> = LEGACY_CAPABILITIES.iter().map(|(_, code)| *code).collect();
    sqlx::query(
        "INSERT INTO public.role_privileges (role_id, privilege_id)
         SELECT old.role_id, p.id
         FROM galaris_migration.document_role_capabilities old
         JOIN public.roles r ON r.id = old.role_id
         JOIN public.privileges p ON p.code = old.code
         WHERE p.code = ANY($1::text[])
         ON CONFLICT DO NOTHING",
    )
    .bind(targets)
    .execute(connection)
    .await?;
    Ok(())
}
