SELECT t.voice_session_id AS session_id, t.id, coalesce(t.sequence, 0) AS sequence, t.id AS run_id,
       t.source_round_id AS source_turn_id, t.resolved_by_round_id AS resolved_by_turn_id, t.topic_id,
       texts.transcript, t.effective_objective, texts.assistant_response, t.status, t.last_error AS error,
       t.created_at AS started_at, t.first_text_at, t.first_audio_at, t.interrupted_at, t.finished_at AS completed_at,
       -- Only a single turn's detail may include the full driver exchange.
       CASE WHEN $2::uuid IS NOT NULL THEN t.execution_result END AS execution_result
FROM public.conversation_rounds t
JOIN public.voice_sessions s ON s.id=t.voice_session_id
JOIN public.messenger_rooms r ON r.id=s.messenger_room_id
LEFT JOIN LATERAL (
    SELECT NULLIF(string_agg(m.text, E'\n' ORDER BY coalesce(p.response_sequence,0), p.sequence, m.text)
                  FILTER (WHERE p.role='input'),'') AS transcript,
           NULLIF(string_agg(m.text, E'\n' ORDER BY coalesce(p.response_sequence,0), p.sequence, m.text)
                  FILTER (WHERE p.role='output'),'') AS assistant_response
    FROM public.conversation_round_messages p JOIN public.messenger_messages m ON m.id=p.message_id
    WHERE p.round_id=t.id AND m.connection_id=r.connection_id AND m.deleted_at IS NULL
) texts ON TRUE
WHERE s.id=ANY($1::uuid[]) AND ($2::uuid IS NULL OR t.id=$2)
ORDER BY s.id, t.sequence ASC NULLS LAST, t.id;
