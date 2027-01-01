use crate::app::process::run_access::{PRINCIPALS, NATIVE_ACL, NATIVE_WRITE_ACL, SHARE_CONFIG};

pub(in crate::app::process) fn context_select_runs(local: impl std::fmt::Display, can_cancel: impl std::fmt::Display) -> String {
    format!("{PRINCIPALS}, scope AS (
            SELECT r.id,r.parent_run_id,
                   (d.deleted_at IS NULL AND d.code IS NOT NULL AND {NATIVE_ACL}) AS readable,
                   (d.deleted_at IS NULL AND d.code IS NOT NULL AND {NATIVE_WRITE_ACL}) AS writable,
                   ($4 IS NOT NULL AND ($7::integer[] IS NULL OR r.launcher_agent_id=ANY($7))) AS delegated
            FROM public.process_runs r
            LEFT JOIN public.process_definitions d ON d.id=r.process_id
            {SHARE_CONFIG}

            WHERE (r.id=$1 OR r.parent_run_id=$1 OR r.id=(
                SELECT parent_run_id FROM public.process_runs WHERE id=$1
            )) AND r.deleted_at IS NULL
         )
         SELECT r.status, $3 AS global, $5 AS admin, {local} AS local_runtime,
           CASE WHEN {local} THEN coalesce(
              ({can_cancel})
              AND (r.engine_metadata#>'{{native,cancel_requested}}') IS DISTINCT FROM 'true'::jsonb,
              false) ELSE false END AS local_control,
           coalesce(s.writable OR s.delegated,false) AS writable,
           coalesce(s.readable,false) AS can_read_definition,
           ARRAY(SELECT id FROM scope WHERE parent_run_id=r.id AND (readable OR delegated)) AS children,
           CASE WHEN s.readable OR s.delegated THEN jsonb_build_object(
            'id',r.id,'status',r.status,'graph',r.launch_snapshot#>'{{definition,graph}}',
            'label',coalesce(r.launch_snapshot->>'process_label',''),
            'workflow_id',r.launch_snapshot->>'workflow_id','start_event_id',r.launch_snapshot->>'start_event_id',
            'definition_revision',r.launch_snapshot#>'{{definition,revision}}','data',r.data,'data_revision',r.data_revision,
            'output',r.output,'error',r.error_message,'error_code',r.error_code,
            'paused',coalesce(r.engine_metadata#>'{{native,paused}}','false'),
            'breakpoints',coalesce(r.engine_metadata#>'{{native,breakpoints}}','[]'),
            'debugger_revision',coalesce(r.engine_metadata#>'{{native,debugger_revision}}','0'),
            'parent_run_id',(SELECT id FROM scope WHERE id=r.parent_run_id AND (readable OR delegated)),
            'duration_seconds',greatest(0,extract(epoch from coalesce(r.finished_at,now())-r.created_at))
           ) END AS view
         FROM public.process_runs r JOIN scope s ON s.id=r.id
         WHERE r.id=$1 AND r.engine_code='galaris'")
}

pub(in crate::app::process) const INSPECT_SELECT_NODE_RUNS: &str = "SELECT (SELECT count(*) FROM public.process_node_runs WHERE run_id=$1),
                coalesce(jsonb_object_agg(node_key,status),'{}'::jsonb)
         FROM (
             SELECT DISTINCT ON (node_key) node_key,status FROM public.process_node_runs
             WHERE run_id=$1 AND NOT (context ? 'multi_instance_child')
             ORDER BY node_key,admission_order DESC,id DESC
         ) latest";

pub(in crate::app::process) const INSPECT_SELECT_NODE_RUNS_2: &str = "SELECT jsonb_build_object('id',id,'node_key',node_key,'status',status,'started_at',started_at,
            'finished_at',finished_at,'output',output,'body_path',coalesce(context->'body_path','[]'),
            'iteration',coalesce(context#>'{loop,index}',context->'foreach_index'))
         FROM public.process_node_runs WHERE run_id=$1
         ORDER BY admission_order,id LIMIT $2 OFFSET $3";

pub(in crate::app::process) const INSPECT_SELECT_RUN_EVENTS: &str = "SELECT jsonb_build_object('id',id,'type',event_type,'payload',payload)
         FROM public.process_run_events WHERE run_id=$1 AND id>$2 AND event_type<>'run.inputs.provenance'
         ORDER BY id LIMIT $3";

pub(in crate::app::process) fn read_select_runs(can_cancel: impl std::fmt::Display) -> String {
    format!("SELECT r.status,coalesce(r.launch_snapshot#>'{{definition,graph}}','{{}}') AS graph,
             coalesce(r.engine_metadata->'native','{{}}') AS state,
             CASE WHEN r.status='waiting' AND r.engine_metadata#>>'{{input_preparation,status}}'
                  IN ('collecting','ready') THEN r.engine_metadata->'input_preparation' END AS preparation,
             CASE WHEN (r.launch_snapshot->>'calendar_dispatch_runtime'='rust'
                       OR r.launch_snapshot->>'mcp_dispatch_runtime'='rust'
                       OR r.launch_snapshot->>'http_dispatch_runtime'='rust' OR r.launch_snapshot->>'event_dispatch_runtime'='rust')
                       AND r.engine_metadata#>>'{{native,execution_profile}}'=$2
                  THEN coalesce(({can_cancel}),false) END AS rust_cancel,
             coalesce(nodes.counts,'{{}}') AS counts,
             greatest(r.created_at,r.started_at,r.finished_at,nodes.last_at,e.created_at) AS last_activity,
             CASE WHEN e.id IS NOT NULL THEN jsonb_build_object('type',e.event_type,'at',e.created_at) END AS last_event,
             CASE WHEN j.id IS NOT NULL THEN jsonb_build_object(
                 'status',j.status,'attempts',j.attempts,'available_at',j.available_at) END AS startup
         FROM public.process_runs r
         LEFT JOIN public.process_start_jobs j ON j.run_id=r.id AND r.status='queued'
         LEFT JOIN LATERAL (
            SELECT id,event_type,created_at FROM public.process_run_events
            WHERE run_id=r.id AND event_type<>'run.inputs.provenance' ORDER BY id DESC LIMIT 1
         ) e ON true
         CROSS JOIN (
            SELECT jsonb_object_agg(status,total) AS counts,max(last_at) AS last_at
            FROM (SELECT status,count(*) AS total,max(coalesce(finished_at,started_at)) AS last_at
                  FROM public.process_node_runs WHERE run_id=$1 GROUP BY status) totals
         ) nodes
         WHERE r.id=$1 AND r.deleted_at IS NULL")
}

pub(in crate::app::process) const ACTIVE_NODES_SELECT_NODE_RUNS: &str = "WITH active AS (
           SELECT id,node_key,status,context,started_at,admission_order
           FROM public.process_node_runs WHERE run_id=$1 AND status IN ('ready','waiting')
           ORDER BY admission_order,id
         ), names AS (
           SELECT id,display_name FROM public.users WHERE to_jsonb(id) IN (
              SELECT context->'human_user_id' FROM active)
         )
         SELECT n.id,n.node_key,n.status,n.context,coalesce(n.started_at,a.created_at) AS since,
                a.status AS attempt,a.prompt,a.work_id,a.child_run_id,
                names.display_name AS assignee,NULL::uuid AS room
         FROM active n
         LEFT JOIN LATERAL (
           SELECT status,prompt,work_id,child_run_id,created_at FROM public.process_node_attempts
           WHERE node_run_id=n.id ORDER BY number DESC,id DESC LIMIT 1
         ) a ON true
         LEFT JOIN names ON to_jsonb(names.id)=coalesce(
             nullif(n.context#>'{activity_question,user_id}','null'::jsonb),n.context->'human_user_id')
         ORDER BY n.admission_order,n.id";

pub(in crate::app::process) const LAST_MILESTONE_SELECT_NODE_RUNS: &str = "SELECT jsonb_build_object('node_key',node_key,'occurrence_id',id,'reached_at',finished_at,
            'body_path',coalesce(context->'body_path','[]'))
         FROM public.process_node_runs WHERE run_id=$1 AND node_key=ANY($2)
           AND status='success' AND finished_at IS NOT NULL
         ORDER BY finished_at DESC,admission_order DESC,id DESC LIMIT 1";

pub(in crate::app::process) const CHECKPOINT_SELECT_NODE_RUNS: &str = "SELECT n.node_key,n.status,
                coalesce(jsonb_typeof(n.context#>'{values,data}')='object',false) AS has_input,
                evidence.completed,evidence.rejected
         FROM public.process_node_runs n
         CROSS JOIN LATERAL (
             SELECT count(*) FILTER(WHERE a.status='completed' AND a.receipt IS NOT NULL)>0 AS completed,
                    count(*)=1 AND count(*) FILTER(WHERE a.status='failed' AND a.receipt->>'status'='rejected')=1 AS rejected
             FROM public.process_node_attempts a WHERE a.node_run_id=n.id
         ) evidence
         WHERE n.run_id=$1 ORDER BY n.admission_order,n.id LIMIT $2";

pub(in crate::app::process) const CHECKPOINT_SELECT_RUNS: &str = "SELECT d.revision,
                (r.launch_snapshot#>>'{definition,xml}'=d.bpmn_xml AND
                 r.launch_snapshot#>'{definition,revision}'=to_jsonb(d.revision)) IS TRUE,
                d.bpmn_xml
         FROM public.process_runs r JOIN public.process_definitions d ON d.id=r.process_id
         WHERE r.id=$1 AND r.engine_code='galaris' AND r.status='error' AND r.deleted_at IS NULL
           AND r.parent_run_id IS NULL AND r.work_id IS NULL AND r.error_code IS DISTINCT FROM 'effect_outcome_unknown'
           AND r.error_code IS DISTINCT FROM 'remote_python_stop_unconfirmed'
           AND r.engine_metadata#>'{native,python,uncertain}' IS DISTINCT FROM 'true'::jsonb
           AND d.deleted_at IS NULL AND NOT d.archived AND d.bpmn_xml IS NOT NULL
           AND d.code=r.launch_snapshot->>'workflow_id'
           AND NOT EXISTS(SELECT FROM public.process_run_files f WHERE f.run_id=r.id AND f.deleted_at IS NULL)
           AND NOT EXISTS(SELECT FROM jsonb_each(r.launch_snapshot) AS s(k,v)
                          WHERE k IN ('files','start_message','start_signal',
                                      'parallel_start_receipts','called_process','compensation_source')
                            AND v NOT IN ('null','false','[]','{}','0','\"\"'))";

pub(in crate::app::process) const READ_SELECT_NODE_RUNS: &str = "SELECT DISTINCT node_key FROM public.process_node_runs
             WHERE run_id=$1 AND status='success' AND node_key=ANY($2::text[])
             ORDER BY node_key";
