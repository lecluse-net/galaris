pub(in crate::app::process) const RECEIPT: &str = "UPDATE public.process_runs SET execution_state=execution_state-'external_cancel_until' WHERE id=$1";

pub(in crate::app::process) const CLAIM_STOP_UPDATE_RUNS: &str = "UPDATE public.process_runs
         SET execution_state=execution_state || jsonb_build_object(
             'external_cancel_until',extract(epoch FROM clock_timestamp()) + $2::float8 + 5)
         WHERE id=$1 AND CASE WHEN jsonb_typeof(execution_state->'external_cancel_until')='number'
             THEN (execution_state->>'external_cancel_until')::numeric <= extract(epoch FROM clock_timestamp())
             ELSE true END";

pub(in crate::app::process) const CANCEL_PENDING_JOB_UPDATE_START_JOBS: &str = "UPDATE public.process_start_jobs SET status='cancelled'
         WHERE id=(SELECT id FROM public.process_start_jobs
                   WHERE run_id=$1 AND status='pending' AND locked_at IS NULL
                   FOR UPDATE SKIP LOCKED)";

pub(in crate::app::process) const REMOTE_FLAG_UPDATE_RUNS: &str = "UPDATE public.process_runs
         SET engine_metadata=engine_metadata || jsonb_build_object('remote_may_continue',$2::boolean),
             updated_at=clock_timestamp() WHERE id=$1";
