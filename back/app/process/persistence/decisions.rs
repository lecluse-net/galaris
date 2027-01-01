pub(in crate::app::process) const APPLY_INSERT_VARIABLE_CHANGES: &str = "WITH history AS (
             INSERT INTO public.process_variable_changes(run_id,occurrence_id,name,origin,previous,value)
             SELECT r.id,$2,key,'run',r.data->key,($3::jsonb)->key
             FROM public.process_runs r CROSS JOIN unnest($4::text[]) AS names(key)
             WHERE r.id=$1 ORDER BY key COLLATE \"C\"
         )
         UPDATE public.process_runs SET data=data||$3::jsonb,data_revision=data_revision+1,
             execution_state=jsonb_set(execution_state,'{data_writers}',
                 COALESCE(execution_state->'data_writers','{}') || COALESCE(
                     (SELECT jsonb_object_agg(key,$2::uuid) FROM jsonb_object_keys($3::jsonb) AS names(key)),
                     '{}'))
         WHERE id=$1";

pub(in crate::app::process) const DEFER_UPDATE_RUNS: &str = "UPDATE public.process_runs SET engine_metadata=jsonb_set(engine_metadata,
        '{native,decision_poll_after}',to_jsonb(clock_timestamp()+interval '1 second')),updated_at=clock_timestamp()
        WHERE id=$1";

pub(in crate::app::process) const ADVANCE_SELECT_NODE_ATTEMPTS: &str = "SELECT id FROM public.process_node_attempts
             WHERE node_run_id=$1 AND number=1 AND status='llm_waiting'";

pub(in crate::app::process) const ADVANCE_UPDATE_NODE_ATTEMPTS: &str = "UPDATE public.process_node_attempts SET input='{}' WHERE id=$1";

pub(in crate::app::process) const ADVANCE_UPDATE_RUNS: &str = "UPDATE public.process_runs SET updated_at=clock_timestamp() WHERE id=$1";

pub(in crate::app::process) const RECORD_ATTEMPT_INSERT_NODE_ATTEMPTS: &str = "INSERT INTO public.process_node_attempts(id,node_run_id,number,status,input)
        VALUES($1,$2,1,'llm_waiting',$3)";

pub(in crate::app::process) const RECORD_ATTEMPT_UPDATE_NODE_RUNS: &str = "UPDATE public.process_node_runs SET started_at=clock_timestamp(),
        context=context||jsonb_build_object('llm_inference_id',$2::uuid) WHERE id=$1";

pub(in crate::app::process) const AUTHORIZE_DECISION_SELECT_RUNS: &str = "SELECT r.process_id,r.launch_snapshot,r.data || coalesce(r.engine_metadata->'native'->'iteration_inputs',jsonb_build_object()) AS data,n.node_key
         FROM public.process_runs r JOIN public.process_node_runs n ON n.run_id=r.id
         JOIN public.process_node_attempts a ON a.node_run_id=n.id
         JOIN public.agents g ON g.id=r.launcher_agent_id
         JOIN public.users u ON u.id=g.user_id
         WHERE r.id=$1 AND n.id=$2 AND a.id=$3 AND g.id=$4 AND u.id=$5 AND u.is_active
           AND r.deleted_at IS NULL AND g.deleted_at IS NULL AND r.engine_code='galaris'
           AND r.status='running' AND n.status='ready' AND a.status='llm_waiting'
           AND a.input=$6
           AND n.context->>'llm_inference_id'=$7 AND (r.launch_snapshot->>'calendar_dispatch_runtime'='rust'
                  OR (r.launch_snapshot->>'http_dispatch_runtime'='rust' AND r.requester_user_id=$5)
                  OR ((r.launch_snapshot->>'event_dispatch_runtime'='rust' OR r.launch_snapshot->>'calendar_dispatch_runtime'='rust')
                      AND r.launch_snapshot->'native_scheduled_requester'=to_jsonb(r.requester_user_id)
                      AND r.launch_snapshot->'native_work_requester'=to_jsonb(r.requester_user_id))
               OR (r.launch_snapshot->>'mcp_dispatch_runtime'='rust' AND r.launch_snapshot ? 'mcp_request'
                      AND r.launch_snapshot->'native_mcp_requester'=to_jsonb(r.requester_user_id)
                      AND r.launch_snapshot->'native_work_requester'=to_jsonb(r.requester_user_id))
               OR (r.launch_snapshot->>'mcp_dispatch_runtime'='rust' AND r.launch_snapshot ? 'native_dossier'
                      AND r.requester_user_id=$5 AND r.launch_snapshot->'native_participant'=to_jsonb(r.requester_user_id)))
           AND r.engine_metadata#>>'{native,execution_profile}'=$8
           AND (r.engine_metadata#>'{native,cancel_requested}') IS DISTINCT FROM 'true'::jsonb
         FOR SHARE OF r,n,a,g,u";
