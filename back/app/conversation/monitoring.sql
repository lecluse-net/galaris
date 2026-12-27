-- Status is room-wide. Errors and responses belong to the latest round
-- that consumed the individual message. Keep payloads out of the counts.
WITH base AS (
    SELECT m.id, m.created_at, room.id AS room_id, a.id AS agent_id,
           matched.round_id, matched.sequence, matched.status AS round_status,
           CASE live.status
               WHEN 'FROZEN' THEN 'READY'
               WHEN 'PREPARING' THEN 'RUNNING'
               WHEN 'CLAIMED' THEN 'RUNNING'
               WHEN 'RUNNING' THEN 'RUNNING'
               WHEN 'WAITING_APPROVAL' THEN 'WAITING_APPROVAL'
               WHEN 'PAUSED' THEN 'PAUSED'
               ELSE 'IDLE'
           END AS runtime_status
    FROM public.agents a
    JOIN public.connections c ON c.agent_id = a.id
    JOIN public.messenger_rooms room ON room.connection_id = c.id AND room.deleted_at IS NULL
    JOIN public.messenger_messages m ON m.messenger_room_id = room.id AND m.connection_id = c.id
    LEFT JOIN public.messenger_users u ON u.id = m.messenger_user_id AND u.deleted_at IS NULL
    CROSS JOIN LATERAL (
        SELECT r.id AS round_id, CASE WHEN r.status='PREPARING' THEN 'RUNNING' ELSE r.status END AS status, r.topic_id, l.sequence
        FROM public.conversation_round_messages l
        JOIN public.conversation_rounds r ON r.id = l.round_id AND r.room_id = room.id
        WHERE l.message_id = m.id AND l.role = 'input' AND r.voice_session_id IS NULL
        ORDER BY r.created_at DESC, r.id DESC LIMIT 1
    ) matched
    CROSS JOIN LATERAL (
        SELECT r.status FROM public.conversation_rounds r
        WHERE r.room_id = room.id AND r.voice_session_id IS NULL
        ORDER BY CASE WHEN r.status IN ('PREPARING','CLAIMED','RUNNING') THEN 0
                      WHEN r.status = 'FROZEN' THEN 1 ELSE 2 END,
                 r.created_at DESC, r.id DESC LIMIT 1
    ) live
    WHERE a.deleted_at IS NULL AND m.deleted_at IS NULL AND m.direction = 'inbound'
      AND ($1::integer IS NULL OR a.user_id = $1)
      AND ($2::integer IS NULL OR a.id = $2)
      AND ($3::text IS NULL OR m.platform = $3)
      AND ($4::uuid IS NULL OR coalesce(matched.topic_id, m.topic_id) = $4)
      AND ($5::date IS NULL OR m.created_at >= ($5::date::timestamp AT TIME ZONE 'UTC'))
      AND ($6::date IS NULL OR m.created_at < (($6::date + 1)::timestamp AT TIME ZONE 'UTC'))
      AND ($7::text IS NULL OR m.text ILIKE $7 OR u.external_id ILIKE $7 OR u.display_name ILIKE $7
           OR m.platform ILIKE $7 OR room.label ILIKE $7 OR room.external_id ILIKE $7
           OR a.first_name ILIKE $7 OR a.last_name ILIKE $7 OR a.code ILIKE $7)
), filtered AS (
    SELECT * FROM base
    WHERE ($8::text IS NULL OR runtime_status = $8)
      AND ($9::boolean IS NULL OR (runtime_status = 'RUNNING') = $9)
      AND (NOT $10::boolean OR round_status = 'ERROR_RESOLVED')
), page_rows AS (
    SELECT * FROM filtered ORDER BY created_at DESC, id DESC LIMIT $12::bigint OFFSET $13::bigint
), items AS (
    SELECT m.created_at, m.id, jsonb_build_object(
        'id', m.id, 'room_id', p.room_id, 'sequence', p.sequence,
        'agent_id', a.id, 'agent_name', nullif(trim(concat_ws(' ', a.first_name, a.last_name)), ''),
        'agent_code', a.code, 'channel_kind', m.platform, 'connection_id', m.connection_id,
        'participant_key', coalesce(m.messenger_user_id::text, ''), 'language', r.language,
        'topic_id', coalesce(r.topic_id, m.topic_id), 'created_at', m.created_at,
        'payload', jsonb_build_object(
            'id', m.remote_message_id, 'local_id', m.id, 'platform', m.platform,
            'text', m.text, 'reply_to', m.reply_to, 'time', trunc(extract(epoch FROM m.created_at)),
            'sender', jsonb_build_object(
                'local_id', coalesce(m.messenger_user_id::text, ''),
                'id', coalesce(nullif(u.external_id, ''), m.metadata->>'sender_id', ''),
                'display_name', coalesce(nullif(u.display_name, ''), m.metadata->>'sender_display_name', ''),
                'agent_id', u.agent_id, 'is_ai', coalesce(u.is_ai, false))),
        'round_id', r.id, 'round_status', r.status,
        'response_text', (
            SELECT o.text FROM public.conversation_round_messages l
            JOIN public.messenger_messages o ON o.id = l.message_id
            WHERE l.round_id = r.id AND l.role = 'output' AND o.deleted_at IS NULL
              AND o.messenger_room_id = p.room_id AND o.connection_id = m.connection_id
            ORDER BY l.response_sequence DESC, l.sequence DESC LIMIT 1),
        'response_error', CASE WHEN r.status NOT IN ('SUCCEEDED', 'COMPLETED') THEN r.last_error END,
        'responded_at', r.finished_at,
        'aggregated_message_count', (SELECT count(*) FROM public.conversation_round_messages l
                                     WHERE l.round_id = r.id AND l.role = 'input')
    ) AS item
    FROM page_rows p
    JOIN public.messenger_messages m ON m.id = p.id
    JOIN public.agents a ON a.id = p.agent_id
    JOIN public.conversation_rounds r ON r.id = p.round_id
    LEFT JOIN public.messenger_users u ON u.id = m.messenger_user_id AND u.deleted_at IS NULL
)
SELECT jsonb_build_object(
    'items', coalesce((SELECT jsonb_agg(item ORDER BY created_at DESC, id DESC) FROM items), '[]'),
    'total', (SELECT count(*) FROM filtered), 'page', $11::bigint, 'page_size', $12::bigint,
    'summary', jsonb_build_object(
        'idle', count(DISTINCT room_id) FILTER (WHERE runtime_status = 'IDLE'),
        'ready', count(DISTINCT room_id) FILTER (WHERE runtime_status = 'READY'),
        'running', count(DISTINCT room_id) FILTER (WHERE runtime_status = 'RUNNING'),
        'errors', count(DISTINCT room_id) FILTER (WHERE round_status = 'ERROR_RESOLVED')
    )
) FROM base
