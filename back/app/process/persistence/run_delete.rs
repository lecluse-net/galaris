pub(in crate::app::process) const REMOVE_TERMINAL_SELECT_RUNS: &str = "SELECT r.launcher_agent_id,r.engine_code='galaris',
                r.status IN ('success','error','cancelled'), r.parent_run_id IS NOT NULL
         FROM public.process_runs r
         JOIN public.process_definitions d ON d.id=r.process_id
         JOIN public.agents a ON a.id=r.launcher_agent_id
         WHERE r.id=$1 AND r.deleted_at IS NULL
           AND CASE WHEN r.engine_code='galaris' THEN d.deleted_at IS NULL AND d.code IS NOT NULL
                    ELSE $2 OR (a.user_id=$3 AND a.deleted_at IS NULL) END
         FOR UPDATE OF r FOR SHARE OF d,a";

pub(in crate::app::process) const ISOLATED_SELECT_RUNS: &str = "SELECT NOT EXISTS(SELECT FROM public.process_runs WHERE parent_run_id=$1 OR root_run_id=$1)
           AND (NOT $2 OR NOT EXISTS(SELECT FROM public.process_start_jobs
                WHERE run_id=$1 AND status NOT IN ('done','cancelled','failed')))";

pub(in crate::app::process) const ERASE_DELETE_RUNS: &str = "DELETE FROM public.process_runs WHERE id=$1 AND launcher_agent_id=$2 RETURNING id";
