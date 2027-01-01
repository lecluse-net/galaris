pub(in crate::app::process) const INSPECT_SELECT_RUNS: &str = "SELECT id,engine_code AS engine,status AS state FROM public.process_runs
         WHERE id=ANY($1) AND launcher_agent_id=$2 AND deleted_at IS NULL";
