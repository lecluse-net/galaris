//! Move the historical Skills service in place before native activation.

use galaris_database::{Postgres, Settings, Transaction, query, query_scalar};
use galaris_dbadmin::native_action::{ActionSpec, Catalogue, NativeAction, Trigger, sql_diagnostic};

const LEGACY: &str = "skill_management";
const CURRENT: &str = "skills";
const SCOPE: &str = "services.management_scope";
const RESERVED: &str = "Historical generic skill 'personnal' must be renamed explicitly before reserving that URI branch; its files and record are preserved";
const COLLISION: &str = "Conflicting Skills Tool identities; migration requires review";

async fn reserved(tx: &mut Transaction<'_, Postgres>, database: &Settings) -> Result<bool, String> {
    query_scalar(
        "SELECT EXISTS(SELECT 1 FROM public.skills
            WHERE owner_agent_id IS NULL AND code = 'personnal' AND deleted_at IS NULL)",
    ).fetch_one(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "check historical reserved Skill code", &error))
}

struct Rename;

impl NativeAction for Rename {
    fn spec(&self) -> ActionSpec {
        ActionSpec {
            key: "app.skill.rename_tool",
            phase: "after_expand",
            checksum: "same-tool-id-explicit-legacy-active-all-v1",
            required: true,
            compatible_checksums: &[],
            requires_schema: &[
                "skills.owner_agent_id", "skills.code", "skills.deleted_at",
                "services.id", "services.code", "services.updated_at",
                "connections.id", "connections.service_id", "connections.active",
                "connection_params.connection_id", "connection_params.param_name", "connection_params.param_value",
            ],
            when_any: &[Trigger::Always],
        }
    }

    fn can_resume_on_current_schema(&self) -> bool { true }

    async fn satisfied(
        &self, tx: &mut Transaction<'_, Postgres>, database: &Settings,
    ) -> Result<bool, String> {
        if reserved(tx, database).await? {
            return Ok(false);
        }
        query_scalar("SELECT NOT EXISTS(SELECT 1 FROM public.services WHERE code = $1)")
            .bind(LEGACY).fetch_one(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "check historical Skills Service identity", &error))
    }

    async fn apply(
        &self, tx: &mut Transaction<'_, Postgres>, database: &Settings, _previously_completed: bool,
    ) -> Result<(), String> {
        if reserved(tx, database).await? {
            return Err(RESERVED.into());
        }
        let legacy: Option<i32> = query_scalar("SELECT id FROM public.services WHERE code = $1 FOR UPDATE")
            .bind(LEGACY).fetch_optional(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "lock historical Skills Service identity", &error))?;
        let Some(legacy) = legacy else { return Ok(()) };
        let collision: bool = query_scalar("SELECT EXISTS(SELECT 1 FROM public.services WHERE code = $1)")
            .bind(CURRENT).fetch_one(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "check for competing Skills Service identity", &error))?;
        if collision {
            return Err(COLLISION.into());
        }
        // Existing rows include NULL resets and are always authoritative.
        // No join to agents: the historical rule is the connection's active
        // flag, not its agent's current archival or authorization state.
        query(
            "WITH active_connections AS MATERIALIZED (
                SELECT id FROM public.connections
                WHERE service_id = $1 AND active ORDER BY id FOR UPDATE
             )
             INSERT INTO public.connection_params (connection_id, param_name, param_value)
             SELECT c.id, $2, 'all' FROM active_connections c
             WHERE NOT EXISTS(
                 SELECT 1 FROM public.connection_params p WHERE p.connection_id = c.id AND p.param_name = $2
             )
             ON CONFLICT (connection_id, param_name) DO NOTHING",
        ).bind(legacy).bind(SCOPE).execute(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "preserve active historical Skills management scopes", &error))?;
        query("UPDATE public.services SET code = $2, updated_at = clock_timestamp() WHERE id = $1")
            .bind(legacy).bind(CURRENT).execute(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "rename historical Skills Service without changing its ID", &error))?;
        Ok(())
    }
}

pub(super) fn register(catalogue: &mut Catalogue) -> Result<(), String> {
    catalogue.register("app.skill", Rename)
}
