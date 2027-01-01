pub(in crate::app::process) const EVENT_SELECT_RUNS: &str = "SELECT NOT EXISTS(SELECT FROM public.process_runs WHERE id=$1)
               AND EXISTS(SELECT FROM public.agents WHERE id=$2 AND deleted_at IS NULL AND (user_id=$3 OR $4))";
