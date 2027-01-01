pub(in crate::app::process) const ARM_INSERT_NODE_ATTEMPTS: &str = r#"WITH admitted AS (
             INSERT INTO public.process_node_attempts(id,node_run_id,number,status,prompt,input)
             VALUES($1,$2,1,'human_waiting',$3,$4) RETURNING node_run_id
           ), waiting AS (
             UPDATE public.process_node_runs n SET status='waiting',started_at=clock_timestamp(),
                 context=n.context||$5 FROM admitted WHERE n.id=admitted.node_run_id RETURNING n.run_id
           )
           UPDATE public.process_runs r SET engine_metadata=jsonb_set(r.engine_metadata,
              '{native,wait_refresh_at}','"infinity"'::jsonb),updated_at=clock_timestamp()
           FROM waiting WHERE r.id=$6 AND r.id=waiting.run_id"#;

pub(in crate::app::process) const WAKE_UPDATE_RUNS: &str = "UPDATE public.process_runs SET engine_metadata=engine_metadata#-'{native,wait_refresh_at}',
          updated_at=clock_timestamp() WHERE id=$1 AND status='running'";

pub(in crate::app::process) const CURRENT_SELECT_NODE_ATTEMPTS: &str = "SELECT r.id,r.launch_snapshot,n.node_key,r.data || coalesce(r.engine_metadata->'native'->'iteration_inputs',jsonb_build_object()) AS data,n.context#>>'{human_request_delivery,room_id}'
         FROM public.process_node_attempts a JOIN public.process_node_runs n ON n.id=a.node_run_id
         JOIN public.process_runs r ON r.id=n.run_id
         WHERE a.id=$1 AND a.status='human_waiting' AND n.status='waiting' AND n.context->'native_human'=to_jsonb(a.id)
          AND n.context->'human_user_id'=to_jsonb($3::integer) AND r.launcher_agent_id=$2
          AND r.engine_code='galaris' AND r.deleted_at IS NULL AND r.status='running'
          AND r.engine_metadata#>>'{native,wait_refresh_at}'='infinity'
          AND r.engine_metadata#>>'{native,execution_profile}'=$4
          AND (r.launch_snapshot->>'http_dispatch_runtime'='rust'
               OR ((r.launch_snapshot->>'event_dispatch_runtime'='rust' OR r.launch_snapshot->>'calendar_dispatch_runtime'='rust')
                      AND r.launch_snapshot->'native_scheduled_requester'=to_jsonb(r.requester_user_id)
                      AND r.launch_snapshot->'native_work_requester'=to_jsonb(r.requester_user_id))
               OR (r.launch_snapshot->>'mcp_dispatch_runtime'='rust' AND r.launch_snapshot ? 'mcp_request'
                      AND r.launch_snapshot->'native_mcp_requester'=to_jsonb(r.requester_user_id)
                      AND r.launch_snapshot->'native_work_requester'=to_jsonb(r.requester_user_id))
               OR (r.launch_snapshot->>'mcp_dispatch_runtime'='rust' AND r.launch_snapshot ? 'native_dossier'
                   AND r.launch_snapshot->'native_participant'=to_jsonb(r.requester_user_id)))
          AND coalesce(r.engine_metadata#>>'{native,cancel_requested}','false')='false'
          FOR UPDATE OF r,n,a";

pub(in crate::app::process) const ANSWER_DECISION_UPDATE_NODE_ATTEMPTS: &str = "UPDATE public.process_node_attempts a SET status='completed',
        receipt=$2,finished_at=clock_timestamp() FROM public.process_node_runs n
        WHERE a.id=$1 AND a.node_run_id=n.id AND a.status='human_waiting' RETURNING n.run_id";

pub(in crate::app::process) const RECEIPT_SELECT_NODE_RUNS: &str = "SELECT a.id,n.run_id,a.receipt
        FROM public.process_node_runs n JOIN public.process_node_attempts a ON a.node_run_id=n.id
        WHERE n.id=$1 AND n.status='waiting' AND n.context->'native_human'=to_jsonb(a.id)
          AND a.status='completed' AND a.finished_at IS NOT NULL AND a.receipt IS NOT NULL
          FOR SHARE OF a";

pub(in crate::app::process) const BATCH_UPDATE_NODE_RUNS: &str = "UPDATE public.process_node_runs SET context=context||jsonb_build_object(
                'human_request_retry_at',clock_timestamp()+interval '1 minute') WHERE id=ANY($1)";

pub(in crate::app::process) const CANDIDATES: &str = "FROM public.process_node_attempts a JOIN public.process_node_runs n ON n.id=a.node_run_id
     JOIN public.process_runs r ON r.id=n.run_id
     WHERE r.engine_code='galaris' AND r.engine_metadata#>>'{native,execution_profile}'=$1
       AND ($2::uuid IS NULL OR r.id=$2)";

pub(in crate::app::process) fn plan_select_min(due: impl std::fmt::Display, close: impl std::fmt::Display, send: impl std::fmt::Display, candidates: impl std::fmt::Display) -> String {
    format!("SELECT extract(epoch FROM min({due}) FILTER (WHERE {close}) - now())::double precision,
                extract(epoch FROM min({due}) FILTER (WHERE {send}) - now())::double precision
         {candidates} AND (({close}) OR ({send}))")
}

pub(in crate::app::process) fn claim_select(columns: impl std::fmt::Display, candidates: impl std::fmt::Display, condition: impl std::fmt::Display, due: impl std::fmt::Display) -> String {
    format!("SELECT n.id AS node,n.node_key AS key,n.context,a.id AS attempt,
                r.id AS run,r.launcher_agent_id AS agent,{columns}
         {candidates} AND {condition} AND {due}<=now()
         ORDER BY {due},a.created_at,a.id LIMIT 20 FOR UPDATE OF r,n,a SKIP LOCKED")
}

pub(in crate::app::process) const APPLY_UPDATE_NODE_RUNS: &str = "UPDATE public.process_node_runs SET context=(context-'human_request_retry_at')||
            jsonb_build_object('human_request_sent',$2::uuid,'human_request_delivery',
              jsonb_build_object('room_id',$3::uuid,'sent_at',clock_timestamp())) WHERE id=$1";

pub(in crate::app::process) const WITHDRAW_UPDATE_NODE_RUNS: &str = "UPDATE public.process_node_runs SET context=(context-'human_request_retry_at')||jsonb_build_object(
            'human_request_closed',clock_timestamp()) WHERE id=$1";
