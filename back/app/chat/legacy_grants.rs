//! Preserve the old Internal Messenger grants before declaration reconciliation.

use galaris_database::{Postgres, Settings, Transaction, query, query_scalar};
use galaris_dbadmin::native_action::{ActionSpec, NativeAction, Trigger, sql_diagnostic};

const GRANT_CODES: [(&str, &str); 4] = [
    ("INTERNAL_MESSENGER_ACCESS", "CHAT_ACCESS"),
    ("INTERNAL_MESSENGER_CALL", "CHAT_CALL"),
    ("INTERNAL_MESSENGER_MANAGE", "CHAT_MANAGE"),
    ("INTERNAL_MESSENGER_SEND", "CHAT_SEND"),
];

pub(super) struct MigrateLegacyGrants;

impl NativeAction for MigrateLegacyGrants {
    fn spec(&self) -> ActionSpec {
        ActionSpec {
            key: "app.chat.migrate_internal_messenger_privilege_grants",
            phase: "before_expand",
            checksum: "v1-copy-four-legacy-grants",
            required: true,
            compatible_checksums: &[],
            requires_schema: &[
                "privileges.id",
                "privileges.code",
                "privileges.display_name",
                "role_privileges.role_id",
                "role_privileges.privilege_id",
            ],
            when_any: &[Trigger::TableNotAdded("privileges")],
        }
    }

    async fn satisfied(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        database: &Settings,
    ) -> Result<bool, String> {
        let (old, new): (Vec<_>, Vec<_>) = GRANT_CODES.into_iter().unzip();
        query_scalar(
            "SELECT NOT EXISTS (
               SELECT 1
                 FROM unnest($1::text[], $2::text[]) AS mapping(old_code, new_code)
                 JOIN public.privileges old ON old.code = mapping.old_code
                 LEFT JOIN public.privileges new ON new.code = mapping.new_code
                WHERE new.id IS NULL
                   OR EXISTS (
                     SELECT 1 FROM public.role_privileges original
                      WHERE original.privilege_id = old.id
                        AND NOT EXISTS (
                          SELECT 1 FROM public.role_privileges copied
                           WHERE copied.role_id = original.role_id
                             AND copied.privilege_id = new.id
                        )
                   )
             )",
        )
        .bind(old)
        .bind(new)
        .fetch_one(&mut **tx)
        .await
        .map_err(|error| sql_diagnostic(database, "check migrated Chat grants", &error))
    }

    async fn apply(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        database: &Settings,
        _previously_completed: bool,
    ) -> Result<(), String> {
        let (old, new): (Vec<_>, Vec<_>) = GRANT_CODES.into_iter().unzip();
        query(
            "INSERT INTO public.privileges (code, display_name)
             SELECT code, 'privilege.' || code FROM unnest($1::text[]) AS target(code)
             ON CONFLICT (code) DO UPDATE SET display_name = EXCLUDED.display_name",
        )
        .bind(&new)
        .execute(&mut **tx)
        .await
        .map_err(|error| sql_diagnostic(database, "ensure replacement Chat privilege codes", &error))?;
        query(
            "INSERT INTO public.role_privileges (role_id, privilege_id)
             SELECT original.role_id, new.id
               FROM unnest($1::text[], $2::text[]) AS mapping(old_code, new_code)
               JOIN public.privileges old ON old.code = mapping.old_code
               JOIN public.privileges new ON new.code = mapping.new_code
               JOIN public.role_privileges original ON original.privilege_id = old.id
             ON CONFLICT DO NOTHING",
        )
        .bind(old)
        .bind(new)
        .execute(&mut **tx)
        .await
        .map_err(|error| sql_diagnostic(database, "copy role grants to replacement Chat privileges", &error))?;
        Ok(())
    }
}
