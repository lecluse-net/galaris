WITH runs AS (/* runs */),
eligible AS (
    SELECT 1 AS section,id,created_at FROM public.work w
    WHERE w.agent_id=$1 AND w.deleted_at IS NULL AND w.status IN ('CREATE','DISPATCH','PLAN','EXEC')
      AND NOT w.cancel_requested AND (w.data->'pause_reasons' @> '["user"]') IS NOT TRUE
      AND NOT (w.paused AND coalesce(jsonb_path_exists(w.data->'pause_reasons','$[*] ? (@ like_regex "^agent:")'),false))
    UNION ALL SELECT 2,id,created_at FROM runs
), selected AS (
    SELECT * FROM eligible ORDER BY section,created_at DESC,
        CASE WHEN section=1 THEN id END DESC,id LIMIT $6::bigint OFFSET $7::bigint
), items AS (
    SELECT s.*,jsonb_build_object(
        'kind','work','id',w.id,'label',w.label,'status',w.status,
        'resource_uri','galaris://work/'||w.id::text,'engine_code',null,'workflow_id',null,
        'revision',w.revision,'objective',left(coalesce(w.objective,''),250),
        'created_at',w.created_at,'state_since',coalesce(w.updated_at,w.created_at),
        'pause_reasons',coalesce(w.data->'pause_reasons','[]'),
        'operational_state',CASE WHEN w.paused OR waits.items IS NOT NULL THEN 'WAITING'
            WHEN w.lease_token IS NOT NULL THEN 'RUNNING' ELSE 'QUEUED' END,
        'waits',coalesce(waits.items,'[]')) AS item
    FROM selected s JOIN public.work w ON s.id=w.id AND s.section=1
    LEFT JOIN LATERAL (
        SELECT jsonb_agg(item ORDER BY ord,created_at,id) AS items FROM (
            SELECT CASE WHEN x.id=w.id THEN 0 ELSE 1 END AS ord,x.created_at,x.id,
                jsonb_build_object('kind',CASE WHEN marker IS NULL THEN 'DELEGATED_WORK'
                    WHEN marker->>'kind'='process' THEN 'PROCESS'
                    WHEN marker->>'kind'='goal_referrer' THEN 'HUMAN_REPLY' ELSE 'AGENT_REPLY' END,
                    'status','PENDING','coordination_work_id',x.id,'response_work_id',x.data->>'resolved_by_work_id',
                    'question',regexp_replace(coalesce(x.objective,''),'<[^>]+>','','g'))
                || jsonb_strip_nulls(jsonb_build_object(
                    'target_agent_id',CASE WHEN marker IS NULL THEN x.agent_id END,
                    'peer_user_id',marker->>'peer_user_id','peer_display',marker->>'peer_display',
                    'room_id',marker->>'room_id','asked_at',marker->>'asked_at','deadline',marker->>'deadline',
                    'process_run_id',marker->>'run_id','process_label',marker->>'process_label')) AS item
            FROM public.work x CROSS JOIN LATERAL (SELECT CASE WHEN jsonb_typeof(x.data->'awaiting_reply')='object'
                THEN x.data->'awaiting_reply' END AS marker) m
            WHERE (x.id=w.id OR x.parent_id=w.id) AND x.deleted_at IS NULL AND x.status NOT IN ('SUCCESS','ERROR')
              AND (marker IS NOT NULL OR (x.id<>w.id AND x.data->'delegated'='true'::jsonb))
            UNION ALL SELECT 2,null,null,jsonb_build_object('kind','CLARIFICATION','status','PENDING','question',
                CASE WHEN jsonb_typeof(w.data->'clarification_questions')='array'
                     THEN array_to_string(ARRAY(SELECT jsonb_array_elements_text(w.data->'clarification_questions')),E'\n')
                     ELSE '' END) WHERE w.data->'pause_reasons' ? 'clarify'
            UNION ALL SELECT 3,null,null,jsonb_build_object('kind','PLAN_STEP','status','PENDING')
                WHERE w.data->'pause_reasons' ? 'plan'
        ) wait_rows
    ) waits ON true
    UNION ALL
    SELECT s.*,jsonb_build_object(
        'kind','process','id',r.id,'label',coalesce(r.launch_snapshot->>'process_label',''),'status',r.status,
        'resource_uri',null,'engine_code',r.engine_code,
        'workflow_id',coalesce(nullif(r.launch_snapshot->>'workflow_id',''),r.launch_snapshot->>'engine_process_id',''),
        'revision',null,'objective',null,'pause_reasons','[]'::jsonb,'created_at',r.created_at,
        'state_since',CASE WHEN r.engine_code<>'galaris' THEN coalesce(r.updated_at,r.started_at,r.created_at)
            ELSE greatest(r.created_at,r.started_at,r.finished_at,signals.updated,
                (SELECT max(coalesce(n.finished_at,n.started_at)) FROM public.process_node_runs n WHERE n.run_id=r.id),
                (SELECT e.created_at FROM public.process_run_events e WHERE e.run_id=r.id AND e.event_type<>'run.inputs.provenance'
                  ORDER BY e.id DESC LIMIT 1)) END,
        'operational_state',CASE WHEN r.engine_code='galaris' AND
            (r.status='unknown' OR r.engine_metadata#>>'{native,error,code}'='effect_outcome_unknown') THEN 'BLOCKED'
            WHEN signals.waiting THEN 'WAITING' ELSE upper(r.status) END,
        'waits',CASE WHEN r.engine_code='galaris' AND r.status='waiting'
                    AND r.engine_metadata#>>'{input_preparation,status}' IN ('collecting','ready')
                  THEN jsonb_build_array(jsonb_build_object('kind','process_inputs') || (r.engine_metadata->'input_preparation'))
                  ELSE '[]'::jsonb END || coalesce(signals.items,'[]'))
    FROM selected s JOIN runs r ON s.section=2 AND s.id=r.id
    LEFT JOIN LATERAL (
        SELECT bool_and(kind NOT IN ('ready','agent_work','work_queue','llm_inference','external_operation','code_execution','engine')) AS waiting,
            max(w.updated_at) AS updated,
            jsonb_agg(jsonb_build_object('kind',kind,'node_key',n.node_key,'since',coalesce(n.started_at,a.created_at))
             || CASE WHEN kind='human_reply' THEN jsonb_build_object('question',
                    left(coalesce(nullif(n.context#>>'{activity_question,question}',''),a.prompt,''),2000))
                 WHEN kind='child_process' AND a.child_run_id IN (SELECT id FROM runs) THEN jsonb_build_object('run_id',a.child_run_id)
                 WHEN w.id IS NOT NULL AND kind IN ('work_queue','agent_work','work_wait','work_paused','authorization')
                    THEN jsonb_build_object('work_uri','galaris://work/'||w.id::text)
                 ELSE '{}'::jsonb END ORDER BY n.admission_order,n.id) AS items
        FROM (SELECT * FROM public.process_node_runs WHERE run_id=r.id AND status IN ('ready','waiting')
              AND r.engine_code='galaris' ORDER BY admission_order,id LIMIT 100) n
        LEFT JOIN LATERAL (SELECT * FROM public.process_node_attempts WHERE node_run_id=n.id ORDER BY number DESC,id DESC LIMIT 1) a ON true
        LEFT JOIN public.work w ON w.id=a.work_id AND w.deleted_at IS NULL
        CROSS JOIN LATERAL (SELECT CASE
            WHEN n.context->'pending_waits'->0 IS NOT NULL THEN CASE
                WHEN n.context#>>'{pending_waits,0,due_at}' IS NOT NULL THEN 'timer' ELSE 'event_wait' END
            WHEN n.context#>>'{activity_question,status}'='pending' OR a.status='human_waiting' THEN 'human_reply'
            WHEN a.status='authorization' THEN 'authorization'
            WHEN a.child_run_id IS NOT NULL THEN 'child_process'
            WHEN w.data->'pause_reasons' ? 'approval' THEN 'authorization'
            WHEN w.paused AND w.data->'pause_reasons' ? 'user' THEN 'work_paused'
            WHEN w.paused THEN 'work_wait'
            WHEN w.lease_token IS NOT NULL THEN 'agent_work'
            WHEN w.id IS NOT NULL THEN 'work_queue'
            WHEN a.status='llm_waiting' THEN 'llm_inference'
            WHEN a.status IN ('rest_ready','tool_ready','started','claiming') THEN 'external_operation'
            WHEN jsonb_path_exists(n.context,'$.code_jobs.* ? (@.submitted == true && @.stopped != true)') THEN 'code_execution'
            WHEN n.status='ready' THEN 'ready' ELSE 'engine' END AS kind) k
    ) signals ON true
)
SELECT jsonb_build_object('agent_id',$1::integer,'observed_at',statement_timestamp(),
    'total',(SELECT count(*) FROM eligible),'page',$5::bigint,'page_size',$6::bigint,
    'items',coalesce(jsonb_agg(item ORDER BY section,created_at DESC,CASE WHEN section=1 THEN id END DESC,id),'[]'))
FROM items
