pub(in crate::app::process) const LOAD_LOCKED_SELECT_RUNS: &str = "SELECT r.id,r.engine_run_id,r.callback_token,r.correlation_id,r.status,r.engine_metadata,
                coalesce(nullif(r.launch_snapshot->>'workflow_id',''),d.engine_process_id) AS workflow_id,
                r.xmin::text AS version
         FROM public.process_runs r JOIN public.agents a ON a.id=r.launcher_agent_id
         JOIN public.process_definitions d ON d.id=r.process_id
         WHERE r.id=$1 AND r.deleted_at IS NULL AND r.engine_code='n8n'
           AND ($2::integer IS NULL OR (a.user_id=$2 AND a.deleted_at IS NULL))
         FOR UPDATE OF r FOR SHARE OF a,d";

pub(in crate::app::process) fn read_select_runs(run_fields: impl std::fmt::Display, launcher: impl std::fmt::Display) -> String {
    format!("SELECT to_jsonb(item) FROM (SELECT {run_fields}
         FROM public.process_runs r LEFT JOIN public.process_definitions d ON d.id=r.process_id
         {launcher} WHERE r.id=$1) item")
}

pub(in crate::app::process) const APPLY_UPDATE_RUNS: &str = "UPDATE public.process_runs SET engine_run_id=coalesce($2,engine_run_id),
         output=coalesce($3,output),raw_snapshot=$4,engine_metadata=engine_metadata||$5,
         error_code=coalesce($6,CASE WHEN error_code<>'observation_unavailable' THEN error_code END),
         error_message=coalesce($7,CASE WHEN error_code IS DISTINCT FROM 'observation_unavailable' THEN error_message END),
         updated_at=clock_timestamp() WHERE id=$1";

pub(in crate::app::process) const FAILED_UPDATE_RUNS: &str = "UPDATE public.process_runs SET engine_metadata=engine_metadata||$2,
         error_code=CASE WHEN $3 THEN 'observation_unavailable' ELSE error_code END,
         error_message=CASE WHEN $3 THEN $4 ELSE error_message END,
         updated_at=clock_timestamp() WHERE id=$1";
