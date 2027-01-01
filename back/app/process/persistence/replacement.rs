pub(in crate::app::process) const BLOCKED_SELECT_RUNS: &str = "SELECT id,work_id,await_work_id,status NOT IN ('success','error','cancelled')
             OR engine_metadata->'remote_may_continue' IS NOT DISTINCT FROM 'true'::jsonb
         FROM public.process_runs
         WHERE work_id=ANY($1) OR await_work_id=ANY($1)
         ORDER BY id FOR SHARE";
