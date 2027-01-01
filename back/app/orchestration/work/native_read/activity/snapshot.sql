WITH visible AS (SELECT w.id, w.revision, w.status, w.paused,
        w.lease_token IS NOT NULL AS leased, w.lease_token, w.parent_id, w.source_work_id,
        w.messenger_message_id, w.next_attempt_at, w.data, w.label, w.lifecycle_timing,
        w.last_error, w.feedback,w.lease_owner,w.lease_expires_at,w.cancel_requested,
        w.objective,w.agent_id,w.requester_agent_id,w.requester_user_id,w.plan IS NOT NULL AS planned
        FROM public.work w JOIN public.agents a ON a.id=w.agent_id AND a.deleted_at IS NULL
        WHERE w.deleted_at IS NULL AND (a.user_id=$3 OR $2) AND w.id=ANY($1))
        SELECT jsonb_build_object(
          'work_id', w.id, 'revision', w.revision, 'phase', w.status,
          'parent_work_id',w.parent_id, 'source_work_id',w.source_work_id,
          'messenger_message_id',w.messenger_message_id, 'next_attempt_at', w.next_attempt_at,
          'attempt_number',COALESCE(latest.phase_count,0), 'attempt_status', latest.status,
          'latest_attempt', CASE WHEN latest.id IS NOT NULL THEN jsonb_build_object(
              'id',latest.id,'attempt_number',latest.attempt_number,'phase',latest.phase,
              'status',latest.status,'started_at',latest.started_at,'finished_at',latest.finished_at) END,
          'last_activity_at',COALESCE(latest.finished_at,latest.started_at),
          'run_id',w.data#>'{_agent_run_identity,request_run_id}',
          'streams_ai_messages',w.data#>'{_agent_run_identity,execution_target,metadata,streams_ai_messages}' IS DISTINCT FROM 'false'::jsonb,
          'delivery_policy',w.data->'delivery_policy',
          '_demand',w.data->>'_original_demand',
          '_question', w.status='EXEC' AND NOT w.cancel_requested AND latest.status='CLAIMED'
             AND (latest.lease_token=w.lease_token OR w.data->'parked_question'=latest.data->'pending_question')
             AND latest.data ? 'pending_question'
             AND NOT latest.data ? 'question_answer',
          '_live',latest.data->'live_activity','_runtime',latest.data->'runtime_activity',
          '_effects',CASE WHEN w.status='EXEC' AND latest.status='CLAIMED'
              AND latest.worker_id=$4 AND latest.finished_at IS NULL
              AND latest.data->'agent_run'=w.data->'_agent_run_identity'
              AND latest.data#>>'{agent_run,driver_code}' IN ('internal','claude_embedded')
              AND latest.data#>'{agent_run,attempt_id}'=to_jsonb(latest.id)
              THEN latest.data#>'{native_tools,effects}' END,
          '_resources',w.data#>'{working_set,resources}',
          '_preflights',coalesce(latest.data->'scope_preflights',w.data->'scope_preflights'),
          'execution_scope',CASE WHEN jsonb_typeof(w.data->'execution_scope')='object' THEN
             jsonb_build_object('schema_version',w.data#>'{execution_scope,schema_version}',
              'revision',w.data#>'{execution_scope,revision}',
              'source_work_id',w.data#>'{execution_scope,source_work_id}',
              'delivery_owner_work_id',w.data#>'{execution_scope,delivery_owner_work_id}',
              'requirement_count',CASE WHEN jsonb_typeof(w.data#>'{execution_scope,requirements}')='array'
                  THEN jsonb_array_length(w.data#>'{execution_scope,requirements}') ELSE 0 END,
              'grant_count',CASE WHEN jsonb_typeof(w.data#>'{execution_scope,grants}')='array'
                  THEN jsonb_array_length(w.data#>'{execution_scope,grants}') ELSE 0 END) END,
          'call_recovery_supported',coalesce(w.lease_owner IS DISTINCT FROM $4 AND
              w.status='EXEC' AND w.leased AND w.lease_expires_at>clock_timestamp() AND NOT w.paused
              AND NOT w.cancel_requested AND w.data#>>'{_agent_run_identity,driver_code}'<>''
              AND w.data#>>'{_agent_run_identity,request_run_id}'<>''
              AND w.data#>'{_agent_run_identity,call_recovery}'='true'::jsonb
              AND w.data#>'{_agent_run_identity,local_interrupt}'='true'::jsonb,false),
          'call_recovery',CASE WHEN latest.data#>>'{call_recovery,run_id}'=w.data#>>'{_agent_run_identity,request_run_id}'
              THEN latest.data->'call_recovery' END,
          '_approval',w.status='EXEC' AND NOT w.cancel_requested
              AND latest.status='CLAIMED' AND latest.finished_at IS NULL AND latest.lease_token=w.lease_token
              AND coalesce(latest.data#>'{runtime_activity,approval}'='true'::jsonb,
                   latest.data#>>'{native_wait,request_id}' IS NOT NULL),
          '_leased',w.leased,'_paused',w.paused,'_reasons',w.data->'pause_reasons',
          '_clarifications',w.data->'clarification_questions', '_own_wait',w.data->'awaiting_reply',
          '_operations',jsonb_build_object(
            'id',w.id,'agent_id',w.agent_id,'requester_agent_id',w.requester_agent_id,
            'objective',CASE WHEN w.data ? 'awaiting_reply' THEN w.objective END,
            'resolved_by',COALESCE(w.data->'resolved_by_work_id',w.data->'resolved_by_task_id'),
            'replacement',w.data->'_replacement', 'planned',w.planned,
            'delegated',w.data->'delegated','children',children.active,
            'identity',w.data ? '_agent_run_identity' AND w.data->'_agent_run_identity'<>'null'::jsonb,
            'driver',w.data#>>'{_agent_run_identity,driver_code}',
            'checkpoint',CASE WHEN w.data ? '_agent_run_checkpoint' THEN
              jsonb_build_object('driver_code',w.data#>'{_agent_run_checkpoint,driver_code}',
                'schema_version',COALESCE(w.data#>'{_agent_run_checkpoint,schema_version}','1'::jsonb),
                'runtime_run_id',w.data#>>'{_agent_run_checkpoint,runtime_run_id}',
                'status',w.data#>>'{_agent_run_checkpoint,status}',
                'data',jsonb_build_object('effects',coalesce(w.data#>'{_agent_run_checkpoint,data,effects}','[]'::jsonb),
                  'version',w.data#>'{_agent_run_checkpoint,data,version}',
                  'format',w.data#>'{_agent_run_checkpoint,data,format}',
                  'resume_safe',w.data#>'{_agent_run_checkpoint,data,resume_safe}',
                  'resume_reconcilable',w.data#>'{_agent_run_checkpoint,data,resume_reconcilable}')) END),
          '_amended',COALESCE(w.data->>'amendment_count','0') NOT IN ('0','','false'),
          '_timing',jsonb_build_object('label',w.label,'admission',w.data->'_startup_timing',
              'lifecycle',w.lifecycle_timing,'claimed',initial.data->'claimed_at',
              'mail_blocked',w.status='ERROR' AND strpos(concat_ws(' ',w.last_error,w.feedback,latest.error),
                   'MailSubscriptionAccessError')>0))
        FROM visible w
        LEFT JOIN LATERAL (
          SELECT jsonb_agg(CASE WHEN $2 OR peer.user_id=$3 THEN
                jsonb_build_object('id',c.id,'agent_id',c.agent_id,
                  'planned', c.plan IS NOT NULL,'delegated',c.data->'delegated',
                  'marker', c.data->'awaiting_reply','resolved_by',COALESCE(c.data->'resolved_by_work_id',c.data->'resolved_by_task_id'),
                  'objective',CASE WHEN c.data ? 'awaiting_reply' OR c.data ? 'delegated' THEN c.objective END)
                -- A remote peer's own questions and edited objective stay private.
                -- Only the original request belongs to the delegating parent.
                ELSE jsonb_build_object('id',c.id,'agent_id',c.agent_id,'delegated',true,
                  'objective',c.data#>>'{delegation,objective}') END
                  ORDER BY c.created_at,c.id) AS active
          FROM public.work c JOIN public.agents peer ON peer.id=c.agent_id AND peer.deleted_at IS NULL
          WHERE c.parent_id=w.id AND c.deleted_at IS NULL AND c.status NOT IN ('SUCCESS','ERROR')
            AND ($2 OR peer.user_id=$3 OR (
                w.requester_user_id=$3 AND c.requester_user_id=$3 AND c.requester_agent_id=w.agent_id
                AND c.source_work_id=w.id AND c.data->'delegated'='true'::jsonb
                AND c.data#>'{delegation,parent}'=to_jsonb(w.id)
                AND c.data#>'{delegation,child}'=to_jsonb(c.id)
                AND c.data#>'{delegation,caller}'=to_jsonb(w.agent_id)
                AND c.data#>'{delegation,target}'=to_jsonb(c.agent_id)
                AND c.data#>'{delegation,owner}'=to_jsonb(peer.user_id)
                AND EXISTS (SELECT FROM public.work_attempts a WHERE a.work_id=c.id AND a.attempt_number=1
                    AND a.data->'native_delegation'=c.data->'delegation')
            ))
        ) children ON true
        LEFT JOIN public.work_attempts initial ON initial.work_id=w.id AND initial.attempt_number=1
        LEFT JOIN LATERAL (
            SELECT a.id,a.worker_id,a.lease_token,a.attempt_number,a.phase,a.status,a.started_at,a.finished_at,a.error,a.data,
              (SELECT count(*) FROM public.work_attempts p WHERE p.work_id=a.work_id AND p.phase=a.phase) AS phase_count
            FROM public.work_attempts a WHERE a.work_id=w.id ORDER BY a.attempt_number DESC LIMIT 1
        ) latest ON true ORDER BY w.id
