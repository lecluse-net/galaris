WITH scope AS MATERIALIZED (
    SELECT id FROM public.agents WHERE user_id = $2 AND deleted_at IS NULL
), work_ids AS MATERIALIZED (
    SELECT w.id, w.created_at FROM public.work w WHERE $4 AND w.topic_id = $1 AND w.deleted_at IS NULL
      AND ($3 OR w.agent_id IN (SELECT id FROM scope))
), rooms_in_scope AS (
    SELECT room.* FROM public.messenger_rooms room JOIN public.connections c ON c.id = room.connection_id
    WHERE room.deleted_at IS NULL AND ($3 OR c.agent_id IN (SELECT id FROM scope))
), round_ids AS MATERIALIZED (
    SELECT r.id, r.created_at, r.voice_session_id, room.label AS room_label
    FROM public.conversation_rounds r JOIN rooms_in_scope room ON room.id = r.room_id
    WHERE r.topic_id = $1 AND (
        ($5 AND r.voice_session_id IS NULL) OR ($6 AND r.voice_session_id IS NOT NULL))
), matched_rooms AS (
    SELECT room.id, room.connection_id, room.external_id, room.label, room.kind, room.conversation_type
    FROM rooms_in_scope room
    WHERE (($5 AND room.conversation_type = 'text') OR ($6 AND room.conversation_type = 'audio'))
      AND (room.topic_id = $1 OR EXISTS (
          SELECT FROM public.conversation_rounds r WHERE r.room_id = room.id AND r.topic_id = $1
      ) OR EXISTS (
          SELECT FROM public.messenger_messages m WHERE m.topic_id = $1 AND m.messenger_room_id = room.id AND m.deleted_at IS NULL
      ) OR EXISTS (
          SELECT FROM public.work w WHERE w.topic_id = $1 AND w.messenger_connection_id = room.connection_id
              AND w.message_group_id = room.external_id AND w.deleted_at IS NULL
              AND ($3 OR w.agent_id IN (SELECT id FROM scope))
      ))
), latest_rounds AS (
    (SELECT * FROM round_ids WHERE voice_session_id IS NULL ORDER BY created_at DESC,id DESC LIMIT $7)
    UNION ALL
    (SELECT * FROM round_ids WHERE voice_session_id IS NOT NULL ORDER BY created_at DESC,id DESC LIMIT $7)
), messages AS (
    SELECT r.id, r.room_id, selected.room_label, r.status, r.created_at, selected.voice_session_id,
        coalesce(r.sequence,0) AS sequence,
        coalesce(nullif(r.effective_objective,''), (
            SELECT m.text FROM public.conversation_round_messages rm
            JOIN public.messenger_messages m ON m.id = rm.message_id AND m.deleted_at IS NULL
            WHERE rm.round_id = r.id AND rm.role = 'input' ORDER BY rm.sequence LIMIT 1
        ),'') AS preview,
        coalesce((SELECT m.text FROM public.conversation_round_messages rm
            JOIN public.messenger_messages m ON m.id = rm.message_id AND m.deleted_at IS NULL
            WHERE rm.round_id = r.id AND rm.role = 'output' ORDER BY rm.response_sequence DESC,rm.sequence DESC LIMIT 1
        ),'') AS response
    FROM latest_rounds selected JOIN public.conversation_rounds r ON r.id=selected.id
)
SELECT jsonb_build_object(
    'summary', jsonb_build_object('rooms',(SELECT count(*) FROM matched_rooms),
      'work_items',(SELECT count(*) FROM work_ids),
      'conversation_rounds',(SELECT count(*) FROM round_ids WHERE voice_session_id IS NULL),
      'voice_turns',(SELECT count(*) FROM round_ids WHERE voice_session_id IS NOT NULL)),
    'rooms', coalesce((SELECT jsonb_agg(to_jsonb(page) ORDER BY page.label,page.external_id,page.id)
      FROM (SELECT * FROM matched_rooms ORDER BY label,external_id,id LIMIT $7) page),'[]'::jsonb),
    'work_items', coalesce((SELECT jsonb_agg(jsonb_build_object('id',w.id,'label',w.label,'objective',w.objective,
            'status',w.status,'agent_id',w.agent_id,
            'agent_name',coalesce(nullif(btrim(concat_ws(' ',g.first_name,g.last_name)),''),g.code),
            'created_at',w.created_at) ORDER BY w.created_at DESC,w.id DESC)
      FROM (SELECT * FROM work_ids ORDER BY created_at DESC,id DESC LIMIT $7) page
      JOIN public.work w ON w.id=page.id LEFT JOIN public.agents g ON g.id=w.agent_id AND g.deleted_at IS NULL),'[]'::jsonb),
    'conversation_rounds', coalesce((SELECT jsonb_agg(to_jsonb(m) - 'voice_session_id' - 'sequence' ORDER BY m.created_at DESC,m.id DESC)
      FROM messages m WHERE m.voice_session_id IS NULL),'[]'::jsonb),
    'voice_turns', coalesce((SELECT jsonb_agg(to_jsonb(m) - 'voice_session_id' || jsonb_build_object('session_id',m.voice_session_id)
            ORDER BY m.created_at DESC,m.id DESC)
      FROM messages m WHERE m.voice_session_id IS NOT NULL),'[]'::jsonb)
)
