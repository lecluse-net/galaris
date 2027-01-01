pub(in crate::app::process) const ELIGIBLE: &str = "FROM public.process_runs r WHERE r.status IN ('queued','running') AND r.deleted_at IS NULL
           AND r.engine_code='galaris' AND (r.launch_snapshot->>'calendar_dispatch_runtime'='rust'
                OR r.launch_snapshot->>'event_dispatch_runtime'='rust'
                OR r.launch_snapshot->>'mcp_dispatch_runtime'='rust' OR r.launch_snapshot->>'http_dispatch_runtime'='rust')
           AND (r.engine_metadata#>>'{native,execution_profile}'=$1
             OR CASE WHEN r.launch_snapshot->'native_import'='true'::jsonb
                     THEN jsonb_array_length(r.launch_snapshot->'files') >
                        coalesce((r.engine_metadata#>>'{native,imported}')::bigint,0)
                     ELSE false END)
           AND r.engine_metadata#>>'{native,wait_refresh_at}' IS DISTINCT FROM 'infinity'
           AND (r.engine_metadata#>'{native,cancel_requested}') IS DISTINCT FROM 'true'::jsonb
           AND ((r.engine_metadata#>'{native,paused}') IS DISTINCT FROM 'true'::jsonb
               OR (r.engine_metadata#>'{native,step_pending}') IS NOT DISTINCT FROM 'true'::jsonb)
           AND NOT EXISTS (
               SELECT FROM public.process_node_runs n
               JOIN public.process_node_attempts a ON a.node_run_id=n.id
               WHERE n.run_id=r.id AND (
                 (n.status='waiting' AND n.context->'native_rest'=to_jsonb(a.id)
                  AND a.status IN ('rest_ready','started') AND n.context->>'rest_uncertain' IS DISTINCT FROM 'true')
               ))";

pub(in crate::app::process) const WAITING_SELECT_NODE_RUNS: &str = "SELECT n.run_id, CASE WHEN a.status='accepted' THEN a.work_id END,
                coalesce(n.context#>>'{activity_question,status}'='answered',false),
                CASE WHEN a.status='llm_waiting' AND pg_input_is_valid(n.context->>'llm_inference_id','uuid')
                     THEN (n.context->>'llm_inference_id')::uuid END
         FROM public.process_node_runs n JOIN public.process_node_attempts a ON a.node_run_id=n.id
         WHERE n.run_id=ANY($1) AND ((n.status='waiting' AND a.status='accepted' AND n.context ? 'native_work')
             OR (n.status='ready' AND a.status='llm_waiting'))";

pub(in crate::app::process) fn transition_select_start_jobs(eligible: impl std::fmt::Display) -> String {
    format!("SELECT r.id,r.process_id,r.launcher_agent_id,r.status,r.launch_snapshot,r.engine_metadata,r.input,
          r.data || coalesce(r.engine_metadata->'native'->'iteration_inputs',jsonb_build_object()) AS data
         {eligible} AND ($2::uuid IS NULL OR r.id=$2)
           AND (r.engine_metadata#>>'{{native,lease_until}}' IS NULL
                OR (r.engine_metadata#>>'{{native,lease_until}}')::timestamptz <= now())
           AND COALESCE((r.engine_metadata#>>'{{native,decision_poll_after}}')::timestamptz<=now(),true)
           AND COALESCE((r.engine_metadata#>>'{{native,loop_after}}')::timestamptz<=now(),true)
           AND COALESCE((r.engine_metadata#>>'{{native,timer_after}}')::timestamptz<=now(),true)
           AND (r.status='running' OR EXISTS(
               SELECT FROM public.process_start_jobs j WHERE j.run_id=r.id AND j.status='pending' AND j.available_at<=now()))
         ORDER BY r.updated_at NULLS FIRST,r.created_at,r.id LIMIT 1 OFFSET $3 FOR UPDATE OF r SKIP LOCKED")
}

pub(in crate::app::process) const TRANSITION_UPDATE_RUNS: &str = "UPDATE public.process_runs SET engine_metadata=engine_metadata || '{\"remote_may_continue\":true}' WHERE id=$1";

pub(in crate::app::process) const ADVANCE_SELECT_NODE_RUNS: &str = "SELECT id,node_key,admission_order,context,started_at IS NOT NULL AS started,status='waiting' AS waiting
         FROM public.process_node_runs
         WHERE run_id=$1 AND (status='ready' OR (status='waiting' AND context ?| ARRAY['native_work','pending_waits','native_human','native_rest']))
         ORDER BY admission_order,id LIMIT 2 FOR UPDATE";

pub(in crate::app::process) const ADVANCE_UPDATE_RUNS: &str = "UPDATE public.process_runs SET engine_metadata=$2,updated_at=clock_timestamp() WHERE id=$1";

pub(in crate::app::process) const ADVANCE_UPDATE_NODE_ATTEMPTS: &str = "UPDATE public.process_node_attempts SET status='completed',finished_at=clock_timestamp(),receipt=$2 WHERE node_run_id=$1 AND status='accepted'";

pub(in crate::app::process) const ADVANCE_UPDATE_NODE_ATTEMPTS_2: &str = "UPDATE public.process_node_attempts SET status='success',finished_at=clock_timestamp(),
                    receipt=CASE WHEN prompt IS NULL AND input ? 'process_model_prompt_sha256'
                        THEN $2::jsonb ELSE $2::jsonb || jsonb_build_object('output',$3::jsonb) END
                    WHERE node_run_id=$1 AND status='llm_waiting'";

pub(in crate::app::process) const ADVANCE_SELECT: &str = "SELECT clock_timestamp()";

pub(in crate::app::process) const ADVANCE_UPDATE_NODE_RUNS: &str = "UPDATE public.process_node_runs SET status='success',started_at=COALESCE(started_at,clock_timestamp()),
             finished_at=clock_timestamp(),output=$2,context=$3 WHERE id=$1";

pub(in crate::app::process) const ADVANCE_UPDATE_RUNS_2: &str = "UPDATE public.process_runs SET status='success',output=$2,finished_at=clock_timestamp(),
             updated_at=clock_timestamp(),engine_metadata=$3 WHERE id=$1";

pub(in crate::app::process) const FILES_AVAILABLE_SELECT_RUNS: &str = "SELECT EXISTS (
                    SELECT FROM public.process_runs r JOIN public.process_node_runs n ON n.run_id=r.id
                WHERE r.id=$1 AND n.output->$2::text=$3 AND n.status='success'
                    AND to_jsonb(n.id)=r.execution_state->'data_writers'->$2::text)";

pub(in crate::app::process) const INITIALIZE_INSERT_VARIABLE_CHANGES: &str = "INSERT INTO public.process_variable_changes (run_id,name,origin,value)
             SELECT $1,key,'initial',value FROM jsonb_each($2::jsonb) ORDER BY key COLLATE \"C\"";

pub(in crate::app::process) const INITIALIZE_UPDATE_START_JOBS: &str = "UPDATE public.process_start_jobs SET status='done',locked_at=NULL WHERE run_id=$1 AND status='pending'";

pub(in crate::app::process) const INITIALIZE_UPDATE_RUNS: &str = "UPDATE public.process_runs SET status='running',engine_run_id=id::text,started_at=clock_timestamp(),
         updated_at=clock_timestamp(),data=$3,
         execution_state=execution_state||'{\"data_initialized\":true,\"data_writers\":{}}',
         engine_metadata=jsonb_set(engine_metadata,'{native}',$2) WHERE id=$1";

pub(in crate::app::process) const ENQUEUE_INSERT_NODE_RUNS: &str = "INSERT INTO public.process_node_runs (id,run_id,node_key,occurrence,admission_order,context)
         VALUES ($1,$2,$3,$4,$5,$6)";

pub(in crate::app::process) const FAIL_UPDATE_NODE_ATTEMPTS: &str = "UPDATE public.process_node_attempts a SET status='error',finished_at=clock_timestamp(),error=$2
        FROM public.process_node_runs n WHERE n.run_id=$1 AND n.id=a.node_run_id AND (a.status IN ('llm_waiting','human_waiting') OR (a.status='accepted' AND n.context ? 'native_work'))";

pub(in crate::app::process) const FAIL_UPDATE_RUNS: &str = "UPDATE public.process_runs SET status='error',output=NULL,finished_at=clock_timestamp(),
         updated_at=clock_timestamp(),error_code=$2,
         error_message=CASE WHEN $2 IN ('calendar_process_unavailable','goal_process_unavailable') THEN 'The scheduled process is no longer available to its agent'
                            WHEN $2='process_unavailable' THEN 'The Process is no longer available to its requester'
                            WHEN $2='process_attachment_unavailable' THEN 'A Process input attachment is no longer available'
                            WHEN $2='remote_python_stop_unconfirmed' THEN 'The Python runner did not confirm sandbox removal'
                            WHEN $2='effect_outcome_unknown' THEN 'The remote operation may have completed. Reconcile before retrying.'
                            WHEN $2 IN ('remote_python_unavailable','invalid_python_inputs','isolated_code_failed',
                                        'invalid_python_invocation') THEN 'The isolated Python activity could not complete'
                            WHEN $2='invalid_timer_deadline' THEN 'The process timer has no valid deadline'
                            ELSE 'The saved process execution state is invalid' END,
         engine_metadata=jsonb_set(engine_metadata,'{native}',
             ((engine_metadata->'native')-'lease'-'lease_until'-'step_pending'-'wait_refresh_at')||'{\"status\":\"error\"}')
         WHERE id=$1";

pub(in crate::app::process) const FAIL_UPDATE_START_JOBS: &str = "UPDATE public.process_start_jobs SET status='failed',locked_at=NULL WHERE run_id=$1 AND status='pending'";

pub(in crate::app::process) const FAIL_UPDATE_NODE_RUNS: &str = "UPDATE public.process_node_runs SET status='error',finished_at=clock_timestamp() WHERE run_id=$1 AND (status='ready' OR (status='waiting' AND context ?| ARRAY['native_work','pending_waits','native_human','native_rest']))";

pub(in crate::app::process) const POLL_UPDATE_RUNS: &str = "UPDATE public.process_runs SET engine_metadata=jsonb_set(engine_metadata,'{native,decision_poll_after}',to_jsonb(clock_timestamp()+interval '2 seconds')),updated_at=clock_timestamp() WHERE id=$1";

pub(in crate::app::process) const WAIT_FOR_WORK_UPDATE_RUNS: &str = "UPDATE public.process_runs SET updated_at=clock_timestamp(),
         engine_metadata=engine_metadata #- '{native,decision_poll_after}' WHERE id=$1";

pub(in crate::app::process) const ADVANCE_UPDATE_NODE_RUNS_2: &str = "UPDATE public.process_node_runs SET status='waiting',started_at=clock_timestamp(),context=jsonb_set(context,'{native_work}',to_jsonb($2::uuid)) WHERE id=$1";

pub(in crate::app::process) const ADVANCE_INSERT_NODE_ATTEMPTS: &str = "INSERT INTO public.process_node_attempts(id,node_run_id,number,status,work_id,input) VALUES($1,$2,1,'accepted',$3,$4)";

pub(in crate::app::process) const PREPARE_SELECT_NODE_RUNS: &str = "SELECT id FROM process_node_runs WHERE id=$1 AND run_id=$2 AND node_key=$3
        AND status='ready' AND started_at IS NOT NULL AND finished_at IS NULL FOR UPDATE";

pub(in crate::app::process) const IMPORT_SELECT_RUNS: &str = "SELECT launch_snapshot=$2 AND launcher_agent_id=$3 AND process_id=$4
                 AND coalesce(engine_metadata#>>'{native,imported}','0')=$5
         FROM public.process_runs WHERE id=$1 AND status IN ('queued','running')
           AND deleted_at IS NULL AND finished_at IS NULL
           AND engine_metadata#>'{native,cancel_requested}' IS DISTINCT FROM 'true'::jsonb
           AND (engine_metadata#>'{native,paused}' IS DISTINCT FROM 'true'::jsonb
             OR engine_metadata#>'{native,step_pending}'='true'::jsonb)
         FOR UPDATE";

pub(in crate::app::process) const IMPORT_INSERT_RUN_FILES: &str = "INSERT INTO public.process_run_files(id,run_id,file_id,uri,name,description,origin_uri,position,created_by)
             VALUES(gen_random_uuid(),$1,$2,$3,$4,$5,$6,$7,$8)";

pub(in crate::app::process) const IMPORT_UPDATE_RUNS: &str = "UPDATE public.process_runs
            SET engine_metadata=jsonb_set(engine_metadata,'{native,imported}',to_jsonb($2::bigint)),
                updated_at=clock_timestamp() WHERE id=$1";

pub(in crate::app::process) const ARM_UPDATE_NODE_RUNS: &str = "UPDATE public.process_node_runs SET started_at=clock_timestamp(),
        context=jsonb_set(context,'{values}',jsonb_build_object('data',$2::jsonb,'results',$3::jsonb))
        WHERE id=$1";

pub(in crate::app::process) const ARM_UPDATE_RUNS: &str = "UPDATE public.process_runs SET engine_metadata=jsonb_set(engine_metadata,'{native}',$2),
        updated_at=clock_timestamp() WHERE id=$1";

pub(in crate::app::process) const DURING_UPDATE_RUNS: &str = "UPDATE public.process_runs SET engine_metadata=jsonb_set(engine_metadata,
                    '{native,decision_poll_after}',to_jsonb(clock_timestamp()+interval '6 seconds'))
                    WHERE id=$1 AND status='running' AND deleted_at IS NULL AND engine_metadata#>'{native,python}'=$2";

pub(in crate::app::process) const STORE_UPDATE_RUNS: &str = "UPDATE public.process_runs SET engine_metadata=jsonb_set(jsonb_set(engine_metadata,
        '{native,python}',$2),'{native,decision_poll_after}',to_jsonb(clock_timestamp()+$3*interval '1 second')),
        updated_at=clock_timestamp() WHERE id=$1";

pub(in crate::app::process) const RECOVER_SELECT_RUNS: &str = "SELECT id FROM public.process_runs WHERE id=$1 AND status='running'
        AND deleted_at IS NULL AND engine_metadata#>'{native,python}'=$2 FOR UPDATE";

pub(in crate::app::process) const UNCONFIRMED_UPDATE_RUNS: &str = "UPDATE public.process_runs SET engine_metadata=engine_metadata ||
        '{\"remote_may_continue\":true}' WHERE id=$1";

pub(in crate::app::process) const STEP_UPDATE_NODE_RUNS: &str = "UPDATE public.process_node_runs SET started_at=coalesce(started_at,clock_timestamp()),
                context=$2 WHERE id=$1";

pub(in crate::app::process) const STEP_UPDATE_RUNS: &str = "UPDATE public.process_runs SET engine_metadata=jsonb_set(engine_metadata,'{native}',$2),
                updated_at=clock_timestamp() WHERE id=$1";

pub(in crate::app::process) const STEP_INSERT_VARIABLE_CHANGES: &str = "WITH journal AS (
            INSERT INTO public.process_variable_changes(run_id,occurrence_id,name,origin,previous)
            SELECT r.id,$2,key,'run',r.data->key FROM public.process_runs r
            CROSS JOIN unnest($3::text[]) AS names(key) WHERE r.id=$1 AND r.data ? key)
            UPDATE public.process_runs SET data=data-$3::text[],execution_state=jsonb_set(execution_state,
            '{data_writers}',coalesce(execution_state->'data_writers','{}')-$3::text[]) WHERE id=$1";

pub(in crate::app::process) const RECONCILE_IMPORTS_SELECT_RUNS: &str = "SELECT id, coalesce((engine_metadata#>>'{native,imported}')::bigint,0)
         FROM public.process_runs WHERE id=ANY($1) AND status IN ('queued','running')
           AND deleted_at IS NULL AND finished_at IS NULL
           AND engine_metadata#>'{native,cancel_requested}' IS DISTINCT FROM 'true'::jsonb
           AND (engine_metadata#>'{native,paused}' IS DISTINCT FROM 'true'::jsonb
             OR engine_metadata#>'{native,step_pending}'='true'::jsonb)";

pub(in crate::app::process) fn load_eligible_runs(eligible: impl std::fmt::Display, filter: impl std::fmt::Display, excluded: impl std::fmt::Display, page: impl std::fmt::Display, offset_param: impl std::fmt::Display) -> String {
    format!("SELECT r.id,extract(epoch FROM greatest(
                (r.engine_metadata#>>'{{native,lease_until}}')::timestamptz,
                (r.engine_metadata#>>'{{native,decision_poll_after}}')::timestamptz,
                (r.engine_metadata#>>'{{native,timer_after}}')::timestamptz,
                (r.engine_metadata#>>'{{native,loop_after}}')::timestamptz,
                CASE WHEN r.status='queued' THEN (SELECT min(j.available_at)
                    FROM public.process_start_jobs j WHERE j.run_id=r.id AND j.status='pending') END,
                now()) - now())::float8 AS delay
             {eligible} {filter} AND r.id <> ALL(${excluded}::uuid[])
             AND (r.status='running' OR EXISTS (SELECT FROM public.process_start_jobs j
                 WHERE j.run_id=r.id AND j.status='pending'))
             ORDER BY delay, r.updated_at NULLS FIRST,r.created_at,r.id LIMIT {page} OFFSET ${offset_param}")
}

pub(in crate::app::process) const RECORD_INSERT_NODE_RUNS: &str = "INSERT INTO public.process_node_runs
        (id,run_id,node_key,occurrence,admission_order,status,context,started_at,finished_at)
        VALUES ($1,$2,$3,$4,$5,'success',$6,statement_timestamp(),statement_timestamp())";

pub(in crate::app::process) const ADVANCE_SELECT_NODE_RUNS_2: &str = "SELECT coalesce(started_at,statement_timestamp()), statement_timestamp()
         FROM public.process_node_runs WHERE id=$1";

pub(in crate::app::process) const ARM_UPDATE_NODE_RUNS_2: &str = "UPDATE public.process_node_runs SET status='waiting',started_at=$2,context=$3 WHERE id=$1";

pub(in crate::app::process) const SINGLE_SELECT: &str = "SELECT statement_timestamp()";

pub(in crate::app::process) const ARM_UPDATE_NODE_RUNS_3: &str = "UPDATE public.process_node_runs SET status='waiting',started_at=clock_timestamp(),
        context=jsonb_set(context,'{pending_waits}',$2) WHERE id=$1";

pub(in crate::app::process) const ARM_UPDATE_RUNS_2: &str = "UPDATE public.process_runs SET updated_at=clock_timestamp(),
        engine_metadata=jsonb_set(jsonb_set(engine_metadata,'{native}',$2),
            '{next_refresh_at}','\"infinity\"'::jsonb) WHERE id=$1";

pub(in crate::app::process) const CONSUME_SELECT_RUN_EVENTS: &str = "SELECT EXISTS(SELECT FROM public.process_run_events
            WHERE run_id=$1 AND event_id=$2 AND source='native'
            AND event_type='run.signal.received' AND payload=$3)";

pub(in crate::app::process) const ARM_SIGNAL_SELECT: &str = "SELECT clock_timestamp()";

pub(in crate::app::process) const ARM_SIGNAL_UPDATE_RUNS: &str = "UPDATE public.process_runs SET engine_metadata=jsonb_set(
      jsonb_set(engine_metadata,'{native}',$2),'{next_refresh_at}',$3) WHERE id=$1";

pub(in crate::app::process) const PRECEDING_SIGNAL_SELECT_SIGNAL_DELIVERIES: &str = "SELECT EXISTS(SELECT FROM public.process_signal_deliveries d
        JOIN public.process_node_runs n ON n.id=d.target_occurrence_id
        WHERE n.id=$1 AND d.settled_at IS NULL
          AND d.emitted_at<(n.context#>>'{pending_waits,0,due_at}')::timestamptz)";

pub(in crate::app::process) const REPEAT_SIGNAL_SELECT_RUN_EVENTS: &str = "SELECT id::bigint,payload FROM public.process_run_events
         WHERE run_id=$1 AND id>$2 AND id<=$3 AND source='native'
         AND event_type='run.signal.received' AND payload->'receipt'=$4
         ORDER BY id LIMIT 1";

pub(in crate::app::process) const REPEAT_SIGNAL_UPDATE_NODE_RUNS: &str = "UPDATE public.process_node_runs
                 SET context=jsonb_set(context,'{signal_cursor}',to_jsonb($2::bigint)) WHERE id=$1";

pub(in crate::app::process) const REPEAT_SIGNAL_UPDATE_RUNS: &str = "UPDATE public.process_runs SET updated_at=clock_timestamp(),
                 engine_metadata=jsonb_set(jsonb_set(engine_metadata,'{native}',$2),'{next_refresh_at}',$3)
                 WHERE id=$1";

pub(in crate::app::process) const INTERRUPT_UPDATE_NODE_RUNS: &str = "UPDATE public.process_node_runs SET status='cancelled',finished_at=clock_timestamp(),
        context=context-'pending_waits' WHERE id=$1";

pub(in crate::app::process) const INTERRUPT_UPDATE_RUNS: &str = "UPDATE public.process_runs SET updated_at=clock_timestamp(),
        engine_metadata=jsonb_set(engine_metadata,'{native}',$2) WHERE id=$1";
