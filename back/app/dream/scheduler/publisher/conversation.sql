eligible AS MATERIALIZED (
    SELECT c.id, conn.agent_id
    FROM public.conversation_rounds c
    JOIN public.messenger_rooms room ON room.id=c.room_id AND room.deleted_at IS NULL
    JOIN public.connections conn ON conn.id=room.connection_id AND conn.active
    WHERE c.status IN ('SUCCEEDED','ERROR_RESOLVED','COMPLETED')
      AND c.topic_id IS NOT NULL AND c.contact_memory_item_id IS NOT NULL
      AND EXISTS (
          SELECT FROM public.conversation_round_messages l
          JOIN public.messenger_messages m ON m.id=l.message_id AND m.deleted_at IS NULL
          WHERE l.round_id=c.id AND l.role='input'
            AND (length(trim(m.text))>0 OR EXISTS (
                SELECT FROM public.messenger_message_files attachment
                JOIN public.messenger_files f ON f.id=attachment.file_id
                WHERE attachment.message_id=m.id AND f.deleted_at IS NULL
            ))
      )
),
audio AS (
    SELECT e.id, string_agg(concat(m.id, ':', m.text, ':',
        (m.metadata->'conversation_audio_transcripts')::text), '|' ORDER BY m.id) AS revision
    FROM eligible e
    JOIN public.conversation_round_messages l ON l.round_id=e.id AND l.role='input'
    JOIN public.messenger_messages m ON m.id=l.message_id AND m.deleted_at IS NULL
    WHERE m.metadata->'conversation_audio_transcripts' IS NOT NULL
    GROUP BY e.id
),
input_files AS (
    SELECT DISTINCT e.id AS round_id, attachment.file_id::text AS file_id
    FROM eligible e
    JOIN public.conversation_round_messages l ON l.round_id=e.id AND l.role='input'
    JOIN public.messenger_message_files attachment ON attachment.message_id=l.message_id
),
-- Follow both edges once per round and Work, even with multiple links or cycles.
evidence_tree(round_id, id) AS (
    SELECT l.round_id, w.id
    FROM public.conversation_work_links l
    JOIN public.work w ON w.id=l.work_id
    WHERE EXISTS (SELECT FROM input_files f WHERE f.round_id=l.round_id)
      AND w.deleted_at IS NULL AND NOT EXISTS (SELECT FROM blocked WHERE id=w.id)
    UNION
    SELECT t.round_id, w.id
    FROM evidence_tree t
    JOIN public.work w ON w.parent_id=t.id OR w.source_work_id=t.id
    WHERE w.deleted_at IS NULL AND NOT EXISTS (SELECT FROM blocked WHERE id=w.id)
),
documents AS (
    SELECT e.id, string_agg(concat(a.id, ':', a.updated_at), '|' ORDER BY a.id) AS revision
    FROM eligible e
    JOIN evidence_tree t ON t.round_id=e.id
    JOIN public.llm_document_analyses a ON a.work_id=t.id AND a.agent_id=e.agent_id
    JOIN input_files f ON f.round_id=e.id AND f.file_id=regexp_replace(a.input->>'uri','^.*/','')
    WHERE a.status='success'
    GROUP BY e.id
),
-- Keep legacy text receipts valid. Only media revisions append a digest.
subjects AS MATERIALIZED (
    SELECT concat_ws(':', e.id::text, encode(sha256(convert_to(
        nullif(concat(audio.revision, '|', documents.revision), '|'), 'UTF8')), 'hex')) AS subject_id
    FROM eligible e
    LEFT JOIN audio ON audio.id=e.id
    LEFT JOIN documents ON documents.id=e.id
)
SELECT count(*) FROM subjects s
LEFT JOIN public.dream_receipts r ON r.mechanism_key='memory.extract_conversation_round'
    AND r.subject_kind='conversation_round' AND r.subject_id=s.subject_id
WHERE r.id IS NULL
