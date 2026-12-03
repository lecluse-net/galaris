//! Preserve retired Memory sharing policies when the Document service is seeded.

use galaris_database::{Postgres, Settings, Transaction, query, query_scalar};
use galaris_dbadmin::native_action::{ActionSpec, NativeAction, sql_diagnostic};

use super::INDEPENDENCE;

const MAPPING: &str = "(VALUES ('document_share','document_share'),
    ('memory_share','document_share'),('memory_sharing','document_sharing'))";

pub(super) struct SharingToolPolicies;

impl NativeAction for SharingToolPolicies {
    fn spec(&self) -> ActionSpec {
        ActionSpec {
            key: "app.document.sharing_tool_policies",
            phase: "after_dataset",
            checksum: "preserve-sharing-function-states-during-document-tool-split-v1",
            required: true,
            compatible_checksums: &[],
            requires_schema: &[],
            when_any: INDEPENDENCE,
        }
    }

    async fn satisfied(
        &self, tx: &mut Transaction<'_, Postgres>, database: &Settings,
    ) -> Result<bool, String> {
        // The destination row is itself the current choice. Even a policy that
        // differs from the legacy aggregate satisfies the one-time transfer.
        query_scalar(&format!(
            "SELECT NOT (EXISTS (
                SELECT 1 FROM public.service_function_state old
                JOIN public.services src ON src.id=old.service_id AND src.code='memory'
                JOIN {MAPPING} mapping(old_name,new_name) ON mapping.old_name=old.function_name
                LEFT JOIN public.services dst ON dst.code='document'
                LEFT JOIN public.service_function_state target ON target.service_id=dst.id
                    AND target.function_name=mapping.new_name AND target.capability_kind=old.capability_kind
                WHERE target.id IS NULL
             ) OR EXISTS (
                SELECT 1 FROM public.connection_function_state old
                JOIN public.connections origin ON origin.id=old.connection_id
                JOIN public.services src ON src.id=origin.service_id AND src.code='memory'
                JOIN {MAPPING} mapping(old_name,new_name) ON mapping.old_name=old.function_name
                LEFT JOIN public.services dst ON dst.code='document'
                LEFT JOIN public.connections recipient ON recipient.service_id=dst.id AND recipient.agent_id=origin.agent_id
                LEFT JOIN public.connection_function_state target ON target.connection_id=recipient.id
                    AND target.function_name=mapping.new_name AND target.capability_kind=old.capability_kind
                WHERE target.id IS NULL))",
        )).fetch_one(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "verify Document sharing tool policy transfer", &error))
    }

    async fn apply(
        &self, tx: &mut Transaction<'_, Postgres>, database: &Settings, _previously_completed: bool,
    ) -> Result<(), String> {
        // The built-in datasets own Service and connection creation. Move
        // only missing exposure policies, preserving explicit overrides.
        for (table, reference, origin, target, connections, stage) in [
            ("service_function_state", "service_id", "src.id", "dst.id", "", "copy document service sharing policies"),
            ("connection_function_state", "connection_id", "origin.id", "recipient.id",
             "JOIN public.connections origin ON origin.service_id=src.id
              JOIN public.connections recipient ON recipient.service_id=dst.id AND recipient.agent_id=origin.agent_id",
             "copy document connection sharing policies"),
        ] {
            query(&format!(
                "WITH merged AS (
                    SELECT {target} AS recipient_id,mapping.new_name,old.capability_kind,
                        max(CASE coalesce(old.state,CASE WHEN old.enabled THEN 'enabled' ELSE 'disabled' END)
                            WHEN 'disabled' THEN 2 WHEN 'ask' THEN 1 ELSE 0 END) AS restrictive
                    FROM public.services src JOIN public.services dst ON dst.code='document' {connections}
                    JOIN public.{table} old ON old.{reference}={origin}
                    JOIN {MAPPING} mapping(old_name,new_name) ON mapping.old_name=old.function_name
                    WHERE src.code='memory' GROUP BY {target},mapping.new_name,old.capability_kind
                 )
                 INSERT INTO public.{table}({reference},function_name,capability_kind,enabled,state)
                 SELECT recipient_id,new_name,capability_kind,restrictive=0,
                    CASE restrictive WHEN 2 THEN 'disabled' WHEN 1 THEN 'ask' ELSE 'enabled' END
                 FROM merged ON CONFLICT ({reference},capability_kind,function_name) DO NOTHING",
            )).execute(&mut **tx).await
                .map_err(|error| sql_diagnostic(database, stage, &error))?;
        }
        Ok(())
    }
}
