SELECT p.id AS run_id,r.id AS round_id,m.id AS anchor,r.language,p.status,
       coalesce(nullif(p.launch_snapshot->>'process_label',''),
                nullif(p.launch_snapshot->>'workflow_id',''),p.id::text) AS label,
       p.engine_metadata#>'{native,summary}' AS summary,
       left(p.error_message,2000) AS error,
       CASE WHEN p.status='success' THEN p.output END AS output,
       coalesce(p.engine_code='galaris' AND p.launch_snapshot#>>'{definition,graph,schema_version}'='galaris.bpmn/v2',false) AS typed
FROM public.conversation_process_links l
JOIN public.process_runs p ON p.id=l.process_run_id AND p.launcher_agent_id=$4 AND p.deleted_at IS NULL
JOIN public.conversation_rounds r ON r.id=l.round_id AND r.room_id=$2 AND r.requester_user_id=$3
JOIN public.conversation_round_messages source ON source.round_id=r.id AND source.role='input'
JOIN public.messenger_messages m ON m.id=source.message_id AND m.messenger_room_id=$2 AND m.connection_id=$5
    AND m.requester_user_id=$3 AND m.platform='internal' AND m.direction='inbound'
    AND m.status='admitted' AND m.deleted_at IS NULL
JOIN public.messenger_users sender ON sender.id=m.sender_messenger_user_id AND sender.service_id=m.service_id
    AND sender.galaris_user_id=$3 AND sender.agent_id IS NULL AND NOT sender.is_ai AND sender.deleted_at IS NULL
WHERE l.id=$1 AND l.notification_state='PENDING' AND l.notification_message_id IS NULL
    AND l.notification_lease_token IS NULL AND l.notification_lease_expires_at IS NULL
    AND p.status IN ('success','error','cancelled')
    AND (p.requester_user_id IS NULL OR p.requester_user_id=$3)
    AND (NOT p.launch_snapshot ? 'native_dossier' OR (
        p.launch_snapshot->'native_dossier'=to_jsonb(r.id)
        AND p.launch_snapshot->'native_participant'=to_jsonb($3::integer)
        AND l.action_key='input-preparation:'||p.process_id::text))
ORDER BY source.sequence DESC LIMIT 1
FOR UPDATE OF l SKIP LOCKED FOR SHARE OF p,r,source,m,sender
