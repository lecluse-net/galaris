pub(in crate::app::process) const MEMORY_DEFINITION_SELECT_DEFINITIONS: &str = "SELECT CASE WHEN code IS NULL THEN agent_id END AS owner,label,description
         FROM public.process_definitions WHERE id=$1 AND deleted_at IS NULL FOR SHARE";

pub(in crate::app::process) const MEMORY_RUN_SELECT_RUNS: &str = "SELECT process_id,launcher_agent_id,launch_snapshot->>'process_label' AS label,output
         FROM public.process_runs WHERE id=$1 AND deleted_at IS NULL AND status='success'
         AND engine_code<>'galaris' AND output IS NOT NULL AND output<>'null'::jsonb FOR SHARE";

pub(in crate::app::process) const AVAILABLE_SUCCESSES: &str = "SELECT 'process_run:'||id::text AS reference FROM public.process_runs
     WHERE launcher_agent_id=$1 AND process_id=$2 AND status='success' AND deleted_at IS NULL";
