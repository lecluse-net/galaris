use crate::app::process::run_access::{PRINCIPALS, NATIVE_WRITE_ACL, SHARE_CONFIG};

pub(in crate::app::process) const LOCKED_RUN_SELECT_DEFINITIONS: &str = "SELECT id FROM public.process_definitions
         WHERE id=$1 AND deleted_at IS NULL AND code IS NOT NULL FOR SHARE";

pub(in crate::app::process) const LOAD_SELECT_RUNS: &str = "SELECT process_id,launcher_agent_id,status,engine_metadata,
                CASE WHEN $3::boolean THEN launch_snapshot #- '{definition,xml}' END AS snapshot
         FROM public.process_runs
         WHERE id=$1 AND deleted_at IS NULL AND engine_code='galaris'
           AND (launch_snapshot->>'calendar_dispatch_runtime'='rust' OR launch_snapshot->>'mcp_dispatch_runtime'='rust'
                OR launch_snapshot->>'http_dispatch_runtime'='rust' OR launch_snapshot->>'event_dispatch_runtime'='rust')
           AND engine_metadata#>>'{native,execution_profile}'=$2
         FOR UPDATE";

pub(in crate::app::process) const EXECUTE_CONTROL_SELECT_RUN_EVENTS: &str = "SELECT event_type,payload FROM public.process_run_events WHERE run_id=$1 AND event_id=$2";

pub(in crate::app::process) const EXECUTE_CONTROL_INSERT_RUN_EVENTS: &str = "WITH recorded AS (
             INSERT INTO public.process_run_events(run_id,event_id,source,event_type,payload)
             VALUES ($1,$3,'native',$4,$5) ON CONFLICT(run_id,event_id) DO NOTHING
             RETURNING run_id
         )
         UPDATE public.process_runs r SET engine_metadata=$2,updated_at=clock_timestamp()
         FROM recorded WHERE r.id=recorded.run_id";

pub(in crate::app::process) const CANCEL_LAB_RUN_SELECT_FINISHED_AT: &str = "SELECT $2::jsonb || jsonb_build_object(
            'definition_revision',launch_snapshot#>'{definition,revision}',
            'duration_seconds',extract(epoch FROM finished_at-started_at))
         FROM public.process_runs WHERE id=$1";

pub(in crate::app::process) const EXECUTE_CANCEL_UPDATE_RUNS: &str = "UPDATE public.process_runs SET engine_metadata=jsonb_set(engine_metadata,
                '{native}', ((engine_metadata->'native') - 'decision_poll_after') ||
                jsonb_build_object('paused',false,'step_pending',false,'python',
                    (engine_metadata#>'{native,python}') || '{\"stop\":\"cancelled\"}'::jsonb)),
                updated_at=clock_timestamp() WHERE id=$1";

pub(in crate::app::process) const EXECUTE_CANCEL_UPDATE_NODE_ATTEMPTS: &str = "UPDATE public.process_node_attempts a SET status='cancelled',finished_at=clock_timestamp()
       FROM public.process_node_runs n WHERE n.run_id=$1 AND n.id=a.node_run_id AND n.status='waiting'
         AND a.status='human_waiting' AND n.context->'native_human'=to_jsonb(a.id)";

pub(in crate::app::process) const EXECUTE_CANCEL_SELECT_NODE_RUNS: &str = "SELECT n.id,a.id,a.work_id FROM public.process_node_runs n
       JOIN public.process_node_attempts a ON a.node_run_id=n.id WHERE n.run_id=$1 AND n.status='waiting' AND a.status='accepted'
       AND a.work_id::text=n.context->>'native_work' FOR UPDATE OF n,a";

pub(in crate::app::process) const EXECUTE_CANCEL_UPDATE_NODE_ATTEMPTS_2: &str = "UPDATE public.process_node_attempts SET status='cancelled',finished_at=clock_timestamp() WHERE id=$1";

pub(in crate::app::process) const EXECUTE_CANCEL_SELECT_NODE_RUNS_2: &str = "SELECT n.id,a.id,(n.context->>'llm_inference_id')::uuid
        FROM public.process_node_runs n JOIN public.process_node_attempts a ON a.node_run_id=n.id
        WHERE n.run_id=$1 AND n.status='ready' AND a.status='llm_waiting' FOR UPDATE OF n,a";

pub(in crate::app::process) const EXECUTE_CANCEL_SELECT_NODE_RUNS_3: &str = "SELECT EXISTS(SELECT FROM public.process_node_runs n
        JOIN public.process_node_attempts a ON a.node_run_id=n.id
        WHERE n.run_id=$1 AND n.status='waiting' AND a.status='started'
        AND a.work_id IS NULL AND a.child_run_id IS NULL)";

pub(in crate::app::process) const EXECUTE_CANCEL_UPDATE_NODE_ATTEMPTS_3: &str = "UPDATE public.process_node_attempts a SET status='cancelled',finished_at=clock_timestamp()
        FROM public.process_node_runs n WHERE n.run_id=$1 AND n.id=a.node_run_id AND n.status='waiting'
        AND a.status='rest_ready'";

pub(in crate::app::process) const EXECUTE_CANCEL_UPDATE_START_JOBS: &str = "UPDATE public.process_start_jobs SET status='cancelled',locked_at=NULL
             WHERE run_id=$1 AND status='pending'";

pub(in crate::app::process) const EXECUTE_CANCEL_UPDATE_RUNS_2: &str = "WITH cancelled AS (
             UPDATE public.process_runs SET status='cancelled',finished_at=clock_timestamp(),
                 updated_at=clock_timestamp(),engine_metadata=$2,
                 error_code=CASE WHEN $6 THEN 'effect_outcome_unknown' ELSE error_code END WHERE id=$1
             RETURNING id,finished_at
         ), nodes AS (
             UPDATE public.process_node_runs n SET status='cancelled',finished_at=r.finished_at
             FROM cancelled r WHERE n.run_id=r.id AND n.status IN ('ready','waiting')
         )
         INSERT INTO public.process_run_events(run_id,event_id,source,event_type,payload)
         SELECT r.id,e.key,'galaris',e.kind,e.payload FROM cancelled r CROSS JOIN (VALUES
             (1,'engine:cancel:requested','engine.cancel.requested',$3::jsonb),
             (2,'engine:cancel:confirmed',$4::text,$5::jsonb)
         ) e(ordinal,key,kind,payload)
         WHERE e.payload IS NOT NULL ORDER BY e.ordinal
         ON CONFLICT(run_id,event_id) DO NOTHING";

pub(in crate::app::process) fn writable_select_definitions() -> String {
    format!("{PRINCIPALS}
         SELECT COALESCE({NATIVE_WRITE_ACL},false)
         FROM public.process_definitions d
         {SHARE_CONFIG}
         WHERE d.id=$1 AND d.code IS NOT NULL AND d.deleted_at IS NULL")
}
