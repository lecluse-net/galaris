SELECT m.id, m.title, m.created_at
FROM public.memory_items m
WHERE m.deleted_at IS NULL AND m.node_kind = 'memory'
  -- Catalogue entries are file/directory nodes. Never accept a stale
  -- catalogue projection as an ordinary memory.
  AND m.managed_source_kind IS DISTINCT FROM 'file_catalogue'
  AND (m.valid_from IS NULL OR m.valid_from <= statement_timestamp())
  AND (m.valid_until IS NULL OR m.valid_until > statement_timestamp())
  AND (
      (m.source_managed AND m.owner_agent_id IS NULL AND m.owner_user_id IS NULL)
      OR ($2 AND m.owner_agent_id IS NOT NULL)
      OR m.owner_agent_id IN (SELECT id FROM public.agents WHERE user_id = $1 AND deleted_at IS NULL)
  )
  -- Recent titles use the local evidence predicate, like the Python home
  -- page. No content materialization or remote file access is requested.
  AND (m.metadata->>'evidence_validator' IS NULL OR EXISTS (
      SELECT FROM public.memory_sources s
      CROSS JOIN LATERAL (
          SELECT CASE WHEN jsonb_typeof(s.metadata->'source_evidence') = 'array'
                      THEN s.metadata->'source_evidence' ELSE '[]'::jsonb END AS parts
      ) evidence
      WHERE s.item_id = m.id AND (
          s.metadata->>'evidence_validator' IS NULL OR (
              s.metadata->>'evidence_validator' = 'conversation'
              AND jsonb_array_length(evidence.parts) > 0
              AND NOT EXISTS (
                  SELECT FROM jsonb_array_elements(evidence.parts) part
                  WHERE NOT EXISTS (
                      SELECT FROM public.messenger_messages msg
                      JOIN public.messenger_rooms room ON room.id = msg.messenger_room_id
                      JOIN public.connections c ON c.id = room.connection_id AND c.active
                      CROSS JOIN LATERAL (SELECT split_part(part->>'uri', '/', -1) AS file_id) ref
                      WHERE msg.id = CASE WHEN part->>'message_id' COLLATE "C"
                          ~ '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$'
                          THEN (part->>'message_id')::uuid END
                        AND msg.deleted_at IS NULL AND room.deleted_at IS NULL
                        AND msg.connection_id = c.id
                        AND CASE WHEN part->>'kind' = 'written' THEN
                            encode(sha256(convert_to(msg.text, 'UTF8')), 'hex') = part#>>'{version,text_sha256}'
                        ELSE EXISTS (
                            SELECT FROM public.messenger_message_files attachment
                            JOIN public.messenger_files f ON f.id = attachment.file_id
                            WHERE attachment.message_id = msg.id AND f.connection_id = msg.connection_id
                              AND f.deleted_at IS NULL AND f.id::text = ref.file_id
                              AND (msg.platform<>'internal' OR EXISTS (
                                  SELECT FROM public.file_agent_access rights
                                  WHERE rights.file_id=f.id AND rights.agent_id=c.agent_id AND rights.in_chat))
                        ) AND CASE
                            WHEN part->>'kind' = 'transcription' THEN
                                encode(sha256(convert_to(regexp_replace(
                                    msg.metadata->'conversation_audio_transcripts'->>ref.file_id,
                                    '^[[:space:]]+|[[:space:]]+$', '', 'g'), 'UTF8')), 'hex')
                                = part#>>'{version,text_sha256}'
                            WHEN part->>'kind' IN ('document_extraction','document_interpretation') THEN EXISTS (
                                SELECT FROM public.llm_document_analyses a
                                WHERE a.agent_id = c.agent_id AND a.status = 'success'
                                  AND a.id::text = part#>>'{version,analysis_ref}'
                                  AND a.work_id::text = part#>>'{version,work_ref}'
                                  AND a.input->>'uri' = part->>'uri'
                            )
                            ELSE false
                        END END
                  )
              )
          )
      )
  ))
ORDER BY m.created_at DESC, m.id DESC
LIMIT $3
