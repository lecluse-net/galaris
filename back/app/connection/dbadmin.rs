//! Preserve deployed function choices, approval requirements, and migration audit.

use galaris_database::{Postgres, Settings, Transaction, query, query_scalar};
use galaris_dbadmin::native_action::{ActionSpec, Catalogue, NativeAction, Trigger, sql_diagnostic};

const FUNCTION_MODES: &str = "v1-binary-system-audit-mail";
const REQUIRED_SCHEMA: &[&str] = &[
    "services.can_disable",
    "services.global_params",
    "connections",
    "connection_params",
    "connection_function_state.state",
    "connection_function_state.enabled",
    "connection_function_state.capability_kind",
    "service_function_state.state",
    "service_function_state.enabled",
    "service_function_state.capability_kind",
];

#[derive(Clone, Copy)]
enum Action {
    FunctionModes,
    RetireMailSetting,
}

impl NativeAction for Action {
    fn spec(&self) -> ActionSpec {
        let (key, checksum, when_any) = match self {
            Self::FunctionModes => (
                "app.connection.function_modes",
                FUNCTION_MODES,
                &[
                    Trigger::ColumnAdded("connection_function_state.state"),
                    Trigger::ColumnAdded("service_function_state.state"),
                ][..],
            ),
            Self::RetireMailSetting => (
                "app.connection.retire_mail_approval_setting",
                "v1-archive-mail-setting-after-function-conversion",
                &[Trigger::Always][..],
            ),
        };
        ActionSpec {
            key, phase: "after_expand", checksum, required: true,
            compatible_checksums: &[], requires_schema: REQUIRED_SCHEMA, when_any,
        }
    }

    async fn satisfied(
        &self, tx: &mut Transaction<'_, Postgres>, database: &Settings,
    ) -> Result<bool, String> {
        match self {
            Self::FunctionModes => modes_complete(tx, database).await,
            Self::RetireMailSetting => query_scalar(
                "SELECT NOT EXISTS(
                    SELECT 1 FROM public.connection_params p
                    JOIN public.connections c ON c.id = p.connection_id
                    JOIN public.services t ON t.id = c.service_id
                    WHERE t.code = 'mail' AND p.param_name = 'approval_required'
                ) AND NOT EXISTS(
                    SELECT 1 FROM public.services WHERE code = 'mail' AND global_params ? 'approval_required'
                )",
            ).fetch_one(&mut **tx).await
                .map_err(|error| sql_diagnostic(database, "verify obsolete Mail approval settings", &error)),
        }
    }

    async fn apply(
        &self, tx: &mut Transaction<'_, Postgres>, database: &Settings, _previously_completed: bool,
    ) -> Result<(), String> {
        // Mail retirement also handles databases whose state columns are already
        // present. The old marker prevents reapplying the opt-in over newer choices.
        convert_modes(tx, database).await?;
        if matches!(self, Self::RetireMailSetting) {
            retire_mail_setting(tx, database).await?;
        }
        Ok(())
    }
}

async fn modes_complete(tx: &mut Transaction<'_, Postgres>, database: &Settings) -> Result<bool, String> {
    let marker: bool = query_scalar(
        "SELECT to_regclass('galaris_migration.function_modes_completed') IS NOT NULL",
    ).fetch_one(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "locate function mode completion marker", &error))?;
    if !marker {
        return Ok(false);
    }
    query_scalar(
        "SELECT EXISTS(SELECT 1 FROM galaris_migration.function_modes_completed WHERE checksum = $1)
           AND NOT EXISTS(SELECT 1 FROM public.connection_function_state WHERE state IS NULL)
           AND NOT EXISTS(SELECT 1 FROM public.service_function_state WHERE state IS NULL)",
    ).bind(FUNCTION_MODES).fetch_one(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "verify historical function mode conversion", &error))
}

async fn execute(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, stage: &str, sql: &str,
) -> Result<(), String> {
    query(sql).execute(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, stage, &error))?;
    Ok(())
}

async fn convert_modes(tx: &mut Transaction<'_, Postgres>, database: &Settings) -> Result<(), String> {
    if modes_complete(tx, database).await? {
        return Ok(());
    }
    execute(tx, database, "create migration audit schema", "CREATE SCHEMA IF NOT EXISTS galaris_migration").await?;
    execute(tx, database, "prepare historical system policy audit",
        "CREATE TABLE IF NOT EXISTS galaris_migration.ignored_system_function_policies (
            source_table text NOT NULL, original_key integer NOT NULL, snapshot jsonb NOT NULL,
            PRIMARY KEY (source_table, original_key)
        )").await?;
    execute(tx, database, "prepare function mode completion marker",
        "CREATE TABLE IF NOT EXISTS galaris_migration.function_modes_completed (checksum text PRIMARY KEY)").await?;

    // Historical rows on a system Service had no effect. Preserve their complete
    // audit without turning an inoperative denial into a current restriction.
    // Both identifiers and joins are fixed by the migration, never by stored input.
    for (table, join) in [
        ("service_function_state", "JOIN public.services t ON t.id = s.service_id"),
        ("connection_function_state", "JOIN public.connections c ON c.id = s.connection_id JOIN public.services t ON t.id = c.service_id"),
    ] {
        execute(tx, database, "archive ignored system function policies", &format!(
            "INSERT INTO galaris_migration.ignored_system_function_policies
             SELECT '{table}', s.id, to_jsonb(s) FROM public.{table} s {join}
             WHERE s.state IS NULL AND NOT t.can_disable ON CONFLICT DO NOTHING",
        )).await?;
        execute(tx, database, "restore inherited function policies on system services", &format!(
            "DELETE FROM public.{table} WHERE id IN (
                SELECT s.id FROM public.{table} s {join} WHERE s.state IS NULL AND NOT t.can_disable
             )",
        )).await?;
        execute(tx, database, "copy binary function modes", &format!(
            "UPDATE public.{table} SET state = CASE WHEN enabled THEN 'enabled' ELSE 'disabled' END
             WHERE state IS NULL",
        )).await?;
    }

    // Mail's positive opt-in becomes ask, unless function policy already denied
    // the operation. A false or absent opt-in cannot grant access.
    execute(tx, database, "preserve Mail approval opt-in and explicit denials",
        "INSERT INTO public.connection_function_state (connection_id, function_name, capability_kind, state, enabled)
         SELECT c.id, f.name, 'tool', 'ask', false FROM public.connections c
         JOIN public.services t ON t.id = c.service_id
         LEFT JOIN public.connection_params p ON p.connection_id = c.id AND p.param_name = 'approval_required'
         CROSS JOIN (VALUES ('mail_send'), ('mail_reply'), ('mail_forward')) f(name)
         LEFT JOIN public.connection_function_state l ON l.connection_id = c.id
             AND l.capability_kind = 'tool' AND l.function_name = f.name
         LEFT JOIN public.service_function_state g ON g.service_id = c.service_id
             AND g.capability_kind = 'tool' AND g.function_name = f.name
         WHERE t.code = 'mail' AND lower(CASE
             WHEN coalesce(t.global_params->'approval_required'->>'forced', 'false') = 'true'
                 THEN t.global_params->'approval_required'->>'value'
             ELSE coalesce(nullif(p.param_value, ''), t.global_params->'approval_required'->>'value', 'false')
         END) IN ('true', '1', 'yes', 'on')
           AND coalesce(l.state, g.state, 'enabled') <> 'disabled'
         ON CONFLICT (connection_id, capability_kind, function_name)
         DO UPDATE SET state = 'ask', enabled = false",
    ).await?;
    query("INSERT INTO galaris_migration.function_modes_completed VALUES ($1) ON CONFLICT DO NOTHING")
        .bind(FUNCTION_MODES).execute(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "record function mode completion marker", &error))?;
    Ok(())
}

async fn retire_mail_setting(tx: &mut Transaction<'_, Postgres>, database: &Settings) -> Result<(), String> {
    execute(tx, database, "prepare historical Mail approval audit",
        "CREATE TABLE IF NOT EXISTS galaris_migration.retired_mail_approval_settings (
            source_table text NOT NULL, original_key integer NOT NULL, snapshot jsonb NOT NULL,
            PRIMARY KEY (source_table, original_key)
        )").await?;
    execute(tx, database, "archive connection Mail approval settings",
        "INSERT INTO galaris_migration.retired_mail_approval_settings
         SELECT 'connection_params', p.id, to_jsonb(p) FROM public.connection_params p
         JOIN public.connections c ON c.id = p.connection_id JOIN public.services t ON t.id = c.service_id
         WHERE t.code = 'mail' AND p.param_name = 'approval_required' ON CONFLICT DO NOTHING",
    ).await?;
    execute(tx, database, "archive service Mail approval settings",
        "INSERT INTO galaris_migration.retired_mail_approval_settings
         SELECT 'tools', id, jsonb_build_object('approval_required', global_params->'approval_required')
         FROM public.services WHERE code = 'mail' AND global_params ? 'approval_required' ON CONFLICT DO NOTHING",
    ).await?;
    execute(tx, database, "remove archived connection Mail approval settings",
        "DELETE FROM public.connection_params p USING public.connections c, public.services t
         WHERE p.connection_id = c.id AND c.service_id = t.id AND t.code = 'mail' AND p.param_name = 'approval_required'",
    ).await?;
    execute(tx, database, "remove archived service Mail approval settings",
        "UPDATE public.services SET global_params = global_params - 'approval_required'
         WHERE code = 'mail' AND global_params ? 'approval_required'",
    ).await
}

pub fn register(catalogue: &mut Catalogue) -> Result<(), String> {
    catalogue.register("app.connection", Action::FunctionModes)?;
    catalogue.register("app.connection", Action::RetireMailSetting)
}
