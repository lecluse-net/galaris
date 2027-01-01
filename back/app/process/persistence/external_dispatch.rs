pub(in crate::app::process) const JOB: &str = "SELECT j.id,j.run_id,j.created_at,j.locked_at,r.status,r.launcher_agent_id,
          r.requester_user_id,r.process_id,r.correlation_id,r.callback_token,r.engine_run_id,
          r.work_id,r.await_work_id,r.parent_run_id,r.root_run_id,r.caller_node_attempt_id,
          r.launch_snapshot,coalesce(r.launch_snapshot->>'workflow_id','') AS workflow
         FROM public.process_start_jobs j JOIN public.process_runs r ON r.id=j.run_id";

pub(in crate::app::process) const CLOSE_UPDATE_START_JOBS: &str = "UPDATE public.process_start_jobs SET status=$2,locked_at=NULL WHERE id=$1";

pub(in crate::app::process) fn authorize_delivery_update(job: impl std::fmt::Display, scope: impl std::fmt::Display) -> String {
    format!("{job} WHERE {scope} AND j.id=$1 AND j.run_id=$2 AND j.status='pending'
            AND j.attempts=$3 AND j.locked_at=$4 FOR UPDATE OF j,r")
}

pub(in crate::app::process) fn dispatch_update(job: impl std::fmt::Display, scope: impl std::fmt::Display, pending: impl std::fmt::Display) -> String {
    format!("{job} WHERE j.id=$2 AND {scope} AND {pending} FOR UPDATE OF j,r SKIP LOCKED")
}

pub(in crate::app::process) const DISPATCH_UPDATE_START_JOBS: &str = "UPDATE public.process_start_jobs SET attempts=attempts+1,locked_at=clock_timestamp()
         WHERE id=$1 RETURNING attempts,locked_at";

pub(in crate::app::process) fn dispatch_select_start_jobs(scope: impl std::fmt::Display) -> String {
    format!("SELECT r.status,r.engine_run_id FROM public.process_start_jobs j
         JOIN public.process_runs r ON r.id=j.run_id
         WHERE {scope} AND j.id=$1 AND j.run_id=$2 AND j.status='pending'
           AND j.attempts=$3 AND j.locked_at=$4 FOR UPDATE OF j,r")
}

pub(in crate::app::process) const DISPATCH_UPDATE_RUNS: &str = "UPDATE public.process_runs SET engine_run_id=$2,updated_at=clock_timestamp()
                         WHERE id=$1 AND engine_run_id IS NULL";

pub(in crate::app::process) const ACCEPT_UPDATE_RUNS: &str = "UPDATE public.process_runs SET engine_run_id=$2,raw_snapshot=$3 WHERE id=$1";

pub(in crate::app::process) const FAIL_UPDATE_RUNS: &str = "UPDATE public.process_runs SET error_code=$2,error_message=$2 WHERE id=$1";

pub(in crate::app::process) const BASE: &str = "UPDATE public.process_start_jobs SET locked_at=NULL,
        available_at=clock_timestamp()+make_interval(secs=>$2::float8) WHERE id=$1";

pub(in crate::app::process) const DESCRIBE_UPDATE_START_JOBS: &str = "UPDATE public.process_start_jobs j SET locked_at=clock_timestamp()
                             FROM public.process_runs r WHERE r.id=j.run_id AND j.id=$1 AND j.run_id=$2
                               AND j.status='pending' AND j.attempts=$3 AND j.locked_at=$4
                               AND r.status='queued' AND r.deleted_at IS NULL RETURNING j.locked_at";
