//! Converge legacy Harness catalogue selections without provisioning runtimes.

use galaris_database::{Settings, query};
use galaris_dbadmin::{
    dataset_merge::{Counts, transactional},
    native_data::Catalogue,
};

const KEY: &str = "app.harnesses.catalogue_runtime_backfill";
const RUNTIME_CATALOGUE: &str = include_str!("runtime_catalogue.json");

// The linked, visible catalogue row is authoritative when present. A pending
// cleanup is not an active selection and must retain its old identity and fields.
const EXISTING: &str = r#"
WITH providers AS (
    SELECT * FROM jsonb_to_recordset($1::text::jsonb->'providers')
        AS p(code text, driver_code text, capabilities jsonb)
), normalized AS MATERIALIZED (
    SELECT assignment.id, agent.id AS agent_id, provider.code, provider.driver_code, provider.capabilities,
           CASE WHEN provider.code = 'openai_messages' THEN harness.id END AS harness_id
    FROM public.agent_harnesses AS assignment
    LEFT JOIN public.agents AS agent ON agent.id = assignment.agent_id AND agent.deleted_at IS NULL
    LEFT JOIN public.harnesses AS harness ON harness.id = assignment.harness_id AND harness.deleted_at IS NULL
    LEFT JOIN providers AS provider ON provider.code = coalesce(
        harness.provider_code, nullif(assignment.provider_code, ''), agent.agent_driver
    )
    WHERE NOT coalesce(
        ($1::text::jsonb->'embedded_drivers' ? agent.agent_driver)
        AND (assignment.provider_metadata->'target_internal') NOT IN
            ('false'::jsonb, 'null'::jsonb, '0'::jsonb, '""'::jsonb, '{}'::jsonb, '[]'::jsonb),
        false
    )
), retired AS (
    DELETE FROM public.agent_harnesses AS assignment
    USING normalized AS wanted
    WHERE assignment.id = wanted.id AND (wanted.agent_id IS NULL OR wanted.code IS NULL)
), repaired AS (
    UPDATE public.agent_harnesses AS assignment
    SET provider_code = wanted.code, capabilities = wanted.capabilities, harness_id = wanted.harness_id
    FROM normalized AS wanted
    WHERE assignment.id = wanted.id AND wanted.agent_id IS NOT NULL AND wanted.code IS NOT NULL
      AND ROW(assignment.provider_code, assignment.capabilities, assignment.harness_id)
          IS DISTINCT FROM ROW(wanted.code, wanted.capabilities, wanted.harness_id)
)
UPDATE public.agents AS agent
SET agent_driver = wanted.driver_code, task_harness_id = wanted.harness_id, updated_at = pg_catalog.now()
FROM normalized AS wanted
WHERE agent.id = wanted.agent_id AND wanted.code IS NOT NULL
  AND ROW(agent.agent_driver, agent.task_harness_id) IS DISTINCT FROM ROW(wanted.driver_code, wanted.harness_id)
"#;

// Normalize legacy agent-only choices in the same pass that creates a
// selection. A replay must not rewrite either side of an unchanged choice.
const LEGACY: &str = r#"
WITH providers AS (
    SELECT * FROM jsonb_to_recordset($1::text::jsonb->'providers')
        AS p(code text, driver_code text, capabilities jsonb)
), legacy AS MATERIALIZED (
    SELECT agent.id, provider.code, coalesce(provider.driver_code, 'internal') AS driver_code,
           provider.capabilities
    FROM public.agents AS agent
    LEFT JOIN providers AS provider ON provider.code = agent.agent_driver AND provider.code <> 'openai_messages'
    WHERE agent.deleted_at IS NULL
      AND NOT ($1::text::jsonb->'embedded_drivers' ? agent.agent_driver)
      AND NOT EXISTS (SELECT 1 FROM public.agent_harnesses WHERE agent_id = agent.id)
), assigned AS (
    INSERT INTO public.agent_harnesses (id, agent_id, provider_code, lifecycle_status, capabilities)
    SELECT pg_catalog.gen_random_uuid(), id, code, 'ready', capabilities FROM legacy WHERE code IS NOT NULL
)
UPDATE public.agents AS agent
SET agent_driver = legacy.driver_code, task_harness_id = NULL, updated_at = pg_catalog.now()
FROM legacy
WHERE agent.id = legacy.id
  AND (agent.agent_driver IS DISTINCT FROM legacy.driver_code OR agent.task_harness_id IS NOT NULL)
"#;

pub fn register(catalogue: &mut Catalogue) -> Result<(), String> {
    catalogue.register_reconciler("app.harnesses", KEY, &[], true, async |ctx| {
        reconcile(ctx.database).await
    })
}

async fn reconcile(database: &Settings) -> Result<(), String> {
    transactional(database, async |tx| {
        let error = |stage, cause| format!("{stage}: {}", database.diagnostic(&cause));
        // A live selection must never race a migration of its old catalogue
        // row. These locks still permit read-only access and use DbAdmin's
        // statement and lock deadlines.
        query("LOCK TABLE public.agents, public.agent_harnesses, public.harnesses IN SHARE ROW EXCLUSIVE MODE")
            .execute(&mut **tx).await.map_err(|cause| error("lock Harness selections for reconciliation", cause))?;
        query(EXISTING).bind(RUNTIME_CATALOGUE).execute(&mut **tx).await
            .map_err(|cause| error("repair persisted Harness selections", cause))?;
        query(LEGACY).bind(RUNTIME_CATALOGUE).execute(&mut **tx).await
            .map_err(|cause| error("backfill agent-only Harness selections", cause))?;
        query("DELETE FROM public.harnesses WHERE provider_code <> 'openai_messages' AND deleted_at IS NULL")
            .execute(&mut **tx).await.map_err(|cause| error("remove superseded bridge catalogue rows", cause))?;
        Ok(Counts::default())
    }).await.map(drop)
}
