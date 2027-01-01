pub(in crate::app::process) const READ_SELECT_RUN_EVENTS: &str = "SELECT id, payload->'changes'->$2::text FROM public.process_run_events
             WHERE run_id=$1 AND event_type='run.inputs.provenance'
               AND (payload->'changes') ? $2 AND ($3::bigint IS NULL OR id<$3)
             ORDER BY id DESC LIMIT $4";

pub(in crate::app::process) const READ_SELECT_RUNS: &str = "SELECT input_provenance->$2::text, (input->$2::text)::text FROM public.process_runs WHERE id=$1";
