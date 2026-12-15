WITH scoped AS (
    SELECT r.*, m.connection_id, m.external_id, m.kind, a.id AS agent_id, a.user_id AS manager,
           nullif(trim(concat_ws(' ',a.first_name,a.last_name)),'') AS agent_name
    FROM public.conversation_rounds r
    JOIN public.messenger_rooms m ON m.id=r.room_id AND m.deleted_at IS NULL
    JOIN public.connections c ON c.id=m.connection_id
    JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL
    WHERE r.id=$1 AND r.voice_session_id IS NULL AND ($2::integer IS NULL OR a.user_id=$2)
), inputs AS (
    SELECT e.id,e.created_at,e.platform,e.user_id,l.sequence,
           sender.external_id,sender.display_name,e.metadata->'sender_profile' AS profile,
           jsonb_build_object(
               'messenger_message_id',e.id,'external_message_id',e.remote_message_id,
               'platform',e.platform,'service_id',e.service_id,'service_code',coalesce(s.code,''),
               'sender_id',sender.id,'sender_external_id',coalesce(sender.external_id,''),
               'sender_display_name',coalesce(sender.display_name,''),
               'sender_contact_id',CASE WHEN sender.is_ai IS NOT TRUE THEN e.contact_memory_item_id END,
               'sender_contact_label',null,'sender_agent_id',sender.agent_id,'sender_is_ai',coalesce(sender.is_ai,false),
               'recipient_id',recipient.id,'recipient_external_id',coalesce(recipient.external_id,''),
               'room_id',r.room_id,'room_external_id',r.external_id,'room_kind',r.kind,'text',e.text,
               'resource_uris',CASE WHEN jsonb_typeof(e.metadata->'resource_uris')='array'
                   THEN jsonb_path_query_array(e.metadata, '$.resource_uris[*] ? (@.type() == "string")')
                   ELSE '[]'::jsonb END,
               'file_ids',coalesce(files.ids,'[]'),'attachments',coalesce(files.items,'[]'),
               'reply_to_external_id',e.reply_to,'timestamp',trunc(extract(epoch FROM e.created_at))
           ) AS payload
    FROM scoped r JOIN public.conversation_round_messages l ON l.round_id=r.id AND l.role='input'
    JOIN public.messenger_messages e ON e.id=l.message_id AND e.deleted_at IS NULL
        AND e.connection_id=r.connection_id AND e.messenger_room_id=r.room_id
    LEFT JOIN public.services s ON s.id=e.service_id
    LEFT JOIN public.messenger_users sender ON sender.service_id=e.service_id
        AND sender.external_id=nullif(CASE WHEN e.direction='inbound' THEN e.user_id ELSE e.metadata->>'sender_id' END,'')
    LEFT JOIN public.messenger_users recipient ON recipient.service_id=e.service_id
        AND recipient.external_id=nullif(CASE WHEN e.direction='inbound' THEN e.metadata->>'recipient_id' ELSE e.user_id END,'')
    LEFT JOIN LATERAL (
        SELECT jsonb_agg(f.id ORDER BY af.position) AS ids,
               jsonb_agg(jsonb_build_object('id',f.id,'uri','','name',coalesce(stored.name,f.name),
                   'mime',f.mime_type,'size',f.size_bytes,'kind',f.kind) ORDER BY af.position) AS items
        FROM public.messenger_message_files af
        JOIN public.messenger_files f ON f.id=af.file_id AND f.connection_id=e.connection_id AND f.deleted_at IS NULL
        LEFT JOIN public.files stored ON stored.id=f.id AND stored.deleted_at IS NULL AND stored.purged_at IS NULL
        WHERE af.message_id=e.id AND (e.platform<>'internal' OR EXISTS (
            SELECT FROM public.file_agent_access rights
            WHERE rights.file_id=f.id AND rights.agent_id=r.agent_id AND rights.in_chat))
    ) files ON true
), notices AS (
    SELECT 'work' AS kind,id,work_id AS target,notification_attempt_count,notification_error,created_at
    FROM public.conversation_work_links WHERE round_id=$1 AND notification_state='UNKNOWN'
    UNION ALL
    SELECT 'process',id,process_run_id,notification_attempt_count,notification_error,created_at
    FROM public.conversation_process_links WHERE round_id=$1 AND notification_state='UNKNOWN'
)
SELECT r.agent_id,jsonb_build_object(
    'id',r.id,'requester_user_id',null,'topic_id',r.topic_id,'agent_id',r.agent_id,'agent_name',r.agent_name,
    'channel_kind',coalesce(newest.platform,'messenger'),'connection_id',r.connection_id,
    'room_id',r.room_id,'participant_key',coalesce(newest.user_id,''),'language',r.language,
    'status',r.status,'execution_result',r.execution_result,'delivery_state',r.delivery_state,
    'effect_started',r.effect_started,'attempt_count',r.attempt_count,
    'last_error',CASE WHEN r.status NOT IN ('SUCCEEDED','COMPLETED') THEN r.last_error END,
    'created_at',r.created_at,'finished_at',r.finished_at,
    'rendered_input',coalesce((SELECT jsonb_agg(payload ORDER BY created_at,id) FROM inputs),'[]'),
    'response_text',(SELECT e.text FROM public.conversation_round_messages l
        JOIN public.messenger_messages e ON e.id=l.message_id AND e.deleted_at IS NULL
          AND e.connection_id=r.connection_id AND e.messenger_room_id=r.room_id
        WHERE l.round_id=r.id AND l.role='output' ORDER BY l.sequence DESC LIMIT 1),
    'unknown_notifications',coalesce((SELECT jsonb_agg(jsonb_build_object(
        'kind',kind,'link_id',id,'target_id',target,'attempt_number',notification_attempt_count,
        'error',notification_error) ORDER BY kind DESC,created_at,id) FROM notices),'[]'),
    'contact_authorization',CASE WHEN nullif(r.contact_permission_key,'') IS NOT NULL THEN jsonb_build_object(
        'permission_id',p.id,'allowed',p.allowed,'manager_user_id',r.manager,
        'external_id',coalesce(contact.external_id,''),'display_name',coalesce(contact.display_name,''),
        'profile',coalesce((SELECT jsonb_object_agg(key,value)
            FROM jsonb_each(CASE WHEN jsonb_typeof(contact.profile)='object' THEN contact.profile ELSE '{}' END)
            WHERE jsonb_typeof(value) IN ('string','boolean')),'{}')) END
)
FROM scoped r
LEFT JOIN (SELECT * FROM inputs ORDER BY created_at DESC,id DESC LIMIT 1) newest ON true
LEFT JOIN (SELECT * FROM inputs ORDER BY sequence DESC LIMIT 1) contact ON true
LEFT JOIN public.permission_decisions p ON p.agent_id=r.agent_id AND p.permission_key=r.contact_permission_key
    AND p.approver_user_id=r.manager AND p.deleted_at IS NULL
