use sqlx::PgConnection;

use crate::core::dbadmin::{
    DbAdminError,
    module_actions::{Contraction, ModuleAction, Phase, Requirement},
};

pub(super) const RETIRE_CONVERSATION_FLAG: ModuleAction = ModuleAction {
    key: "app.services.retire_conversation_flag",
    phase: Phase::AfterExpand,
    checksum: "explicit-conversation-tool-policy-v1",
    compatible_checksums: &[],
    once_per_checksum: false,
    required: true,
    contractions: &[Contraction::RenamedColumn {
        from_table: "tools",
        table: "services",
        column: "conversation_enabled",
    }],
    requires_schema: &[Requirement {
        table: "services",
        column: Some("conversation_tools"),
    }],
    predicate: |delta| {
        delta.column_removed("tools", "conversation_enabled")
            || delta.column_removed("services", "conversation_enabled")
    },
    // Schema expansion installs the empty allowlist prescribed for legacy services
    // by decision 0308. Preserve every already explicit allowlist as stored.
    apply: |_, _| Box::pin(async { Ok(()) }),
    postcondition: |connection, _| Box::pin(check_policy(connection)),
};

async fn check_policy(connection: &mut PgConnection) -> Result<bool, DbAdminError> {
    let legacy_definition: bool = sqlx::query_scalar(
        "SELECT EXISTS (
            SELECT FROM pg_catalog.pg_attribute a
            JOIN pg_catalog.pg_attrdef d ON d.adrelid=a.attrelid AND d.adnum=a.attnum
            WHERE a.attrelid='public.services'::regclass
              AND a.attname='conversation_enabled' AND NOT a.attisdropped
              AND a.atttypid='pg_catalog.bool'::regtype AND a.attnotnull
              AND pg_catalog.pg_get_expr(d.adbin,d.adrelid)='false'
        )",
    )
    .fetch_one(&mut *connection)
    .await?;
    if !legacy_definition {
        return Err(DbAdminError::Plan(
            "Unrecognized definition of public.services.conversation_enabled".into(),
        ));
    }

    let row_security: String = sqlx::query_scalar("SELECT current_setting('row_security')")
        .fetch_one(&mut *connection)
        .await?;
    sqlx::query("SET LOCAL row_security=off")
        .execute(&mut *connection)
        .await?;
    let valid_policy: bool = sqlx::query_scalar(
        "SELECT NOT EXISTS (
            SELECT FROM public.services
            WHERE CASE WHEN jsonb_typeof(conversation_tools) = 'object' THEN
                EXISTS (
                    SELECT FROM jsonb_each(conversation_tools) AS branch
                    WHERE CASE WHEN jsonb_typeof(branch.value) = 'array' THEN
                        EXISTS (SELECT FROM jsonb_array_elements(branch.value) AS tool(value)
                                WHERE jsonb_typeof(tool.value) <> 'string')
                    ELSE true END
                )
            ELSE true END
        )",
    )
    .fetch_one(&mut *connection)
    .await?;
    sqlx::query("SELECT set_config('row_security', $1, true)")
        .bind(row_security)
        .execute(connection)
        .await?;
    if !valid_policy {
        return Err(DbAdminError::Plan(
            "Invalid explicit conversation tool policy in public.services.conversation_tools"
                .into(),
        ));
    }
    Ok(true)
}
