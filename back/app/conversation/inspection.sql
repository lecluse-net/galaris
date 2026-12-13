SELECT a.id,jsonb_build_object(
 'round',jsonb_build_object('id',r.id,'room_id',r.room_id,'voice_session_id',r.voice_session_id,
    'topic_id',r.topic_id,'contact_memory_item_id',r.contact_memory_item_id,'language',r.language,
    'status',r.status,'execution_result',r.execution_result,'delivery_state',r.delivery_state,
    'effect_started',r.effect_started,'effect_started_at',r.effect_started_at,'lease_expires_at',r.lease_expires_at,
    'attempt_count',r.attempt_count,'last_error',r.last_error,'created_at',r.created_at,'finished_at',r.finished_at),
 'room',jsonb_build_object('id',m.id,'connection_id',m.connection_id,'external_id',m.external_id,
    'label',m.label,'kind',m.kind,'conversation_type',m.conversation_type),
 'agent',jsonb_build_object('id',a.id,'code',a.code,'first_name',a.first_name,'last_name',a.last_name,
    'job_title',a.job_title,'personality',a.personality,'job_description',a.job_description,'driver',a.agent_driver),
 'messages',coalesce((SELECT jsonb_agg(jsonb_build_object(
    'id',e.id,'role',l.role,'sequence',l.sequence,'response_sequence',l.response_sequence,
    'consumed_at',l.consumed_at,'direction',e.direction,'platform',e.platform,'messenger_user_id',e.messenger_user_id,
    'topic_id',e.topic_id,'contact_memory_item_id',e.contact_memory_item_id,'text',e.text,'status',e.status,'created_at',e.created_at)
    ORDER BY l.role,l.response_sequence NULLS FIRST,l.sequence,e.created_at,e.id)
    FROM public.conversation_round_messages l JOIN public.messenger_messages e ON e.id=l.message_id
    WHERE l.round_id=r.id AND e.deleted_at IS NULL AND e.connection_id=c.id AND e.messenger_room_id=m.id),'[]'),
 'attempts',coalesce((SELECT jsonb_agg(jsonb_build_object(
    'id',t.id,'round_id',t.round_id,'attempt_number',t.attempt_number,'status',t.status,
    'error',t.error,'started_at',t.started_at,'finished_at',t.finished_at) ORDER BY t.attempt_number)
    FROM public.conversation_round_attempts t WHERE t.round_id=r.id),'[]'),
 'work_links',coalesce((SELECT jsonb_agg(jsonb_build_object('id',l.id,'round_id',r.id,'work_id',l.work_id,
    'work_uri','galaris://work/'||l.work_id::text,'action_key',l.action_key,'notification_state',l.notification_state,
    'notification_message_id',l.notification_message_id,'notification_error',l.notification_error,
    'notification_work_attempt_count',l.notification_work_attempt_count,'created_at',l.created_at) ORDER BY l.created_at,l.id)
    FROM public.conversation_work_links l JOIN public.work w ON w.id=l.work_id
    WHERE l.round_id=r.id AND w.deleted_at IS NULL AND w.agent_id=a.id),'[]'),
 'work_amendments',coalesce((SELECT jsonb_agg(jsonb_build_object('id',b.id,'work_id',b.work_id,
    'work_uri','galaris://work/'||b.work_id::text,'source_kind',b.source_kind,'source_id',b.source_id,
    'disposition',b.disposition,'instruction',b.instruction,'reason',b.reason,'created_at',b.created_at,
    'applied_at',b.applied_at) ORDER BY b.created_at,b.id)
    FROM public.work_amendments b JOIN public.work w ON w.id=b.work_id WHERE w.deleted_at IS NULL
    AND w.agent_id=a.id AND b.source_id IN ('text:'||r.id::text,'conversation_round:'||r.id::text)),'[]'),
 'process_links',coalesce((SELECT jsonb_agg(jsonb_build_object('id',l.id,'round_id',r.id,'process_run_id',l.process_run_id,
    'action_key',l.action_key,'notification_state',l.notification_state,'notification_message_id',l.notification_message_id,
    'notification_error',l.notification_error,'created_at',l.created_at) ORDER BY l.created_at,l.id)
    FROM public.conversation_process_links l JOIN public.process_runs p ON p.id=l.process_run_id
    WHERE l.round_id=r.id AND p.deleted_at IS NULL AND p.launcher_agent_id=a.id),'[]'))
FROM public.conversation_rounds r JOIN public.messenger_rooms m ON m.id=r.room_id
JOIN public.connections c ON c.id=m.connection_id JOIN public.agents a ON c.agent_id=a.id
WHERE r.id=$1 AND (r.voice_session_id IS NOT NULL)=$4 AND m.deleted_at IS NULL AND a.deleted_at IS NULL
AND (r.voice_session_id IS NULL OR EXISTS (SELECT FROM public.voice_sessions s
    WHERE s.id=r.voice_session_id AND s.messenger_room_id=m.id AND s.deleted_at IS NULL FOR SHARE))
AND ($2::integer IS NULL OR a.user_id=$2) AND ($3::integer[] IS NULL OR a.id=ANY($3))
FOR SHARE OF r,m,c,a
