-- Project only runtime facts and the last explicit failure. Never return the
-- full execution trace, provider request or response, or attempt data.
SELECT jsonb_build_object(
    'metadata', (
        SELECT jsonb_object_agg(k, v)
        FROM jsonb_each(CASE WHEN jsonb_typeof(w.execution_result->'metadata')='object'
            THEN w.execution_result->'metadata' ELSE '{}'::jsonb END) m(k,v)
        WHERE k IN ('run_id','runtime_run_id','runtime_status','driver_code','effort',
            'execution_strategy','model_code','model_name','budget_exhausted')
            AND jsonb_typeof(v) IN ('boolean','string','number') AND length(v::text)<=1000
    ),
    'driver_code',left(w.dispatch_result->>'driver_code',100),
    'effort',coalesce(nullif(w.effort::text,''),'standard'),
    'route',left(w.dispatch_result#>>'{decision,route}',100),
    'success',w.execution_result->'success',
    'tools_used',(
        SELECT jsonb_agg(name ORDER BY first_use) FROM (
            SELECT tool#>>'{}' AS name,min(position) AS first_use
            FROM jsonb_array_elements(CASE WHEN jsonb_typeof(w.execution_result->'tools_used')='array'
                THEN w.execution_result->'tools_used' ELSE '[]'::jsonb END) WITH ORDINALITY t(tool,position)
            WHERE jsonb_typeof(tool)='string' AND length(tool::text)<=256
            GROUP BY tool ORDER BY first_use LIMIT 128
        ) tools
    ),
    'failure',CASE WHEN w.status='ERROR' THEN jsonb_build_object(
        'code',left(w.execution_result#>>'{metadata,failure_code}',1000),
        'contract_code',left(w.execution_result#>>'{failure,code}',1000),
        'structured',left(w.execution_result#>>'{metadata,failure_reason}',1000),
        'contract',left(w.execution_result#>>'{failure,message}',1000),
        'result',CASE WHEN w.execution_result->'success'='false'::jsonb
            THEN left(w.execution_result->>'result',1000) END,
        'message',(
            SELECT jsonb_build_object('content',left(msg->>'content',1000),
                'tool',CASE WHEN msg->>'type'='tool' THEN left(msg->>'tool_name',200) END)
            FROM jsonb_array_elements(CASE WHEN jsonb_typeof(w.execution_result->'messages')='array'
                THEN w.execution_result->'messages' ELSE '[]'::jsonb END) WITH ORDINALITY t(msg,position)
            WHERE msg->'success'='false'::jsonb AND jsonb_typeof(msg->'content')='string'
                AND nullif(btrim(msg->>'content'),'') IS NOT NULL
            ORDER BY position DESC LIMIT 1
        ),
        'attempt',(
            SELECT jsonb_build_object('id',a.id,'error',left(a.error,1000),'retryable',a.retryable)
            FROM public.work_attempts a WHERE a.work_id=w.id ORDER BY a.attempt_number DESC LIMIT 1
        ),
        'call',(
            SELECT jsonb_build_object('id',c.id,'status',c.status,'provider',left(c.provider_name,256),
                'model',left(coalesce(nullif(c.effective_model,''),c.requested_model),256),
                'finish_reason',left(c.finish_reason,256),'error',left(c.error,1000),
                'started_at',c.started_at,'completed_at',c.completed_at,'duration',c.duration)
            FROM public.llm_calls c WHERE c.work_id=w.id AND c.deleted_at IS NULL
              AND ((c.correlation_ref IS NULL AND c.process_run_id IS NULL)
                -- A Work decision carries its profile selector as its correlation.
                OR ((c.correlation_ref IS NULL OR c.work_attempt_id IS NOT NULL)
                    AND c.purpose IN ('agent.exec','agent.execution','agent.dispatch','agent.planning',
                                      'agent.planning_recovery','agent.synthesis'))
                OR (c.work_attempt_id IS NOT NULL AND c.correlation_ref =
                     concat('work:',c.work_id,':attempt:',c.work_attempt_id)))
            ORDER BY c.started_at DESC,c.id DESC LIMIT 1
        )
    ) END
)
FROM public.work w WHERE w.id=$1 AND w.deleted_at IS NULL
