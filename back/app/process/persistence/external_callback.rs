pub(in crate::app::process) const RECORD_SELECT_RUNS: &str = "SELECT engine_code AS engine,callback_token AS token,engine_run_id AS remote,
                    await_work_id IS NOT NULL AND await_resolved_at IS NULL AS pending,
                    nullif(launch_snapshot->>'authorization_permit','') IS NOT NULL AS permit,
                    status,started_at,
                    coalesce(nullif(launch_snapshot->>'workflow_id',''),process_id::text) AS code
             FROM public.process_runs WHERE id=$1 AND deleted_at IS NULL FOR UPDATE";

pub(in crate::app::process) const RECORD_SELECT_RUN_EVENTS: &str = "SELECT EXISTS(SELECT FROM public.process_run_events WHERE run_id=$1 AND event_id=$2)";

pub(in crate::app::process) const RECORD_INSERT_RUN_EVENTS: &str = "INSERT INTO public.process_run_events(run_id,source,event_type,event_id,payload)
             VALUES ($1,$2,$3,$4,$5),($1,$2,$6,NULL,$7)";

pub(in crate::app::process) const PROJECT_UPDATE_RUNS: &str = "UPDATE public.process_runs SET engine_run_id=coalesce(nullif(engine_run_id,''),nullif($2,'')),
         output=coalesce($3,output),
         error_code=coalesce($4,CASE WHEN NOT $6 THEN error_code END),
         error_message=coalesce($5,CASE WHEN NOT $6 THEN error_message END),
         engine_metadata=CASE WHEN $6 THEN
           (engine_metadata-'last_refresh_error_code'-'last_refresh_failed_at') ||
           jsonb_build_object('last_observed_at',clock_timestamp(),'refresh_failures',0,
             'last_refresh_error',NULL,'next_refresh_at',NULL,'observation_degraded',false)
           ELSE engine_metadata END,
         updated_at=clock_timestamp() WHERE id=$1";

pub(in crate::app::process) const APPEND_INSERT_RUN_EVENTS: &str = "INSERT INTO public.process_run_events(run_id,source,event_type,event_id,payload)
         VALUES ($1,$2,$3,$4,$5)";

pub(in crate::app::process) const TRANSITION_SELECT_RUNS: &str = "SELECT status,started_at,
                coalesce(nullif(launch_snapshot->>'workflow_id',''),process_id::text) AS code
         FROM public.process_runs WHERE id=$1 FOR UPDATE";

pub(in crate::app::process) const ADVANCE_UPDATE_RUNS: &str = "UPDATE public.process_runs SET status=$2,updated_at=$3,
             engine_metadata=engine_metadata || jsonb_build_object('last_state_change_at',$4::text),
             started_at=CASE WHEN $2 IN ('running','waiting') THEN coalesce(started_at,$3) ELSE started_at END,
             finished_at=CASE WHEN $5 THEN $3 ELSE finished_at END WHERE id=$1";

pub(in crate::app::process) const RESOLVE_SELECT_RUNS: &str = "SELECT await_work_id,coalesce(nullif(launch_snapshot->>'process_label',''),launch_snapshot->>'workflow_id','None'),
         status,output,error_message FROM public.process_runs
         WHERE id=$1 AND await_work_id IS NOT NULL AND await_resolved_at IS NULL
           AND status IN ('success','error','cancelled') FOR UPDATE";

pub(in crate::app::process) const RESOLVE_UPDATE_RUNS: &str = "UPDATE public.process_runs SET await_resolved_at=clock_timestamp(),updated_at=clock_timestamp() WHERE id=$1";

pub(in crate::app::process) const RECONCILE_SELECT_RUNS: &str = "SELECT (launch_snapshot->>'authorization_permit')::uuid AS permit,
                launcher_agent_id,status,engine_run_id
         FROM public.process_runs
         WHERE id=$1 AND status IN ('success','error','cancelled')
           AND nullif(launch_snapshot->>'authorization_permit','') IS NOT NULL";
