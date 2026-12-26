use sqlx::PgConnection;

use crate::core::dbadmin::{
    DbAdminError,
    module_actions::{ModuleAction, Phase, Requirement, TransitionSet},
};

const LEGACY_CAPABILITIES: &[(&str, &str)] = &[
    ("MEMORY_ACCESS", "DOCUMENT_ACCESS"),
    ("MEMORY_EDIT", "DOCUMENT_EDIT"),
    ("MEMORY_ADMIN", "DOCUMENT_ADMIN"),
    ("MEMORY_ASSIGN_ALL_USERS", "DOCUMENT_ASSIGN_ALL_USERS"),
];

pub(super) const PRESERVE: ModuleAction = ModuleAction {
    key: "app.document.role_capabilities_preserve",
    phase: Phase::BeforeExpand,
    required: true,
    contractions: &[],
    requires_schema: &[],
    predicate: needs_independence,
    apply: |connection, delta| Box::pin(preserve(connection, delta)),
    postcondition: |_, delta| Box::pin(async move { Ok(snapshot(delta)?.is_some()) }),
};

pub(super) const RESTORE: ModuleAction = ModuleAction {
    key: "app.document.role_capabilities_restore",
    phase: Phase::AfterDataset,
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
    apply: |connection, delta| Box::pin(restore(connection, delta)),
    postcondition: |connection, delta| Box::pin(restored(connection, delta)),
};

fn needs_independence(delta: &TransitionSet<'_>) -> bool {
    delta.column_removed("memory_items", "share_id")
        || delta.table_added("documents")
        || delta.column_added("documents", "owner_agent_id")
        || delta.table_added("document_urls")
}

#[derive(Clone, Default)]
struct Grants(Vec<(i32, String)>);

fn snapshot(delta: &TransitionSet<'_>) -> Result<Option<Grants>, DbAdminError> {
    Ok(delta.context.lock().map_err(|_| DbAdminError::Message("Cannot read document grants"))?
        .get::<Grants>().cloned())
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
    let grants = if fresh_install {
        Vec::new()
    } else {
        capture(connection).await?
    };
    delta.context.lock().map_err(|_| DbAdminError::Message("Cannot capture document grants"))?
        .insert(Grants(grants));
    Ok(())
}

async fn capture(connection: &mut PgConnection) -> Result<Vec<(i32, String)>, DbAdminError> {
    // Keep the captured roles and grants stable through the target dataset and restore.
    sqlx::query(
        "LOCK TABLE public.roles, public.privileges, public.role_privileges
            IN SHARE ROW EXCLUSIVE MODE",
    )
    .execute(&mut *connection)
    .await?;
    let (sources, targets): (Vec<_>, Vec<_>) = LEGACY_CAPABILITIES.iter().copied().unzip();
    // An existing target permission belongs to the operator. Recreating
    // document_urls or another column must never reinstate revoked grants.
    Ok(sqlx::query_as(
        "SELECT rp.role_id, mapping.target
         FROM public.role_privileges rp
         JOIN public.privileges p ON p.id = rp.privilege_id
         JOIN unnest($1::text[], $2::text[]) AS mapping(source, target) ON mapping.source = p.code
         WHERE NOT EXISTS (SELECT FROM public.privileges WHERE code=mapping.target)",
    )
    .bind(sources)
    .bind(targets)
    .fetch_all(connection)
    .await?)
}

fn grants(delta: &TransitionSet<'_>) -> Result<(Vec<i32>, Vec<String>), DbAdminError> {
    let saved = snapshot(delta)?.ok_or(DbAdminError::Message("Missing document grant snapshot"))?;
    Ok(saved.0.into_iter().unzip())
}

async fn restored(connection: &mut PgConnection, delta: &TransitionSet<'_>) -> Result<bool, DbAdminError> {
    let (roles, codes) = grants(delta)?;
    Ok(sqlx::query_scalar(
        "SELECT NOT EXISTS (
         SELECT FROM unnest($1::integer[], $2::text[]) old(role_id,code)
         JOIN public.roles r ON r.id=old.role_id
         LEFT JOIN public.privileges p ON p.code=old.code
         LEFT JOIN public.role_privileges rp ON rp.role_id=r.id AND rp.privilege_id=p.id
         WHERE rp.role_id IS NULL)",
    ).bind(roles).bind(codes).fetch_one(connection).await?)
}

async fn restore(connection: &mut PgConnection, delta: &TransitionSet<'_>) -> Result<(), DbAdminError> {
    let (roles, codes) = grants(delta)?;
    sqlx::query(
        "INSERT INTO public.role_privileges (role_id, privilege_id)
         SELECT old.role_id, p.id
         FROM unnest($1::integer[], $2::text[]) old(role_id,code)
         JOIN public.roles r ON r.id=old.role_id
         JOIN public.privileges p ON p.code=old.code
         ON CONFLICT DO NOTHING",
    ).bind(roles).bind(codes).execute(&mut *connection).await?;
    if !restored(connection, delta).await? {
        return Err(DbAdminError::Message("Document privileges could not be transferred"));
    }
    Ok(())
}
