SELECT CASE
    WHEN jsonb_typeof(source.metadata) IS DISTINCT FROM 'object' THEN 0
    WHEN NOT (source.metadata ?| ARRAY['evidence_validator', 'source_evidence']) THEN 1
    WHEN source.metadata->>'evidence_validator' = 'conversation' THEN (
        SELECT CASE
            WHEN count(*) = 0 OR bool_or(parts.decision = 0) THEN 0
            WHEN bool_or(parts.decision = 2) THEN 2 ELSE 1
        END
        FROM (
            SELECT CASE
                WHEN jsonb_typeof(part.value) IS DISTINCT FROM 'object'
                  OR jsonb_typeof(part.value->'ref') IS DISTINCT FROM 'string'
                  OR char_length(part.value->>'ref') NOT BETWEEN 1 AND 200
                  OR jsonb_typeof(part.value->'message_id') IS DISTINCT FROM 'string'
                  OR jsonb_typeof(part.value->'version') IS DISTINCT FROM 'object'
                  OR (part.value ? 'coverage'
                      AND jsonb_typeof(part.value->'coverage') IS DISTINCT FROM 'object')
                  OR (part.value ? 'text' AND (
                      jsonb_typeof(part.value->'text') IS DISTINCT FROM 'string'
                      OR char_length(part.value->>'text') > 8000))
                  OR (part.value->>'uri' IS NOT NULL AND (
                      jsonb_typeof(part.value->'uri') IS DISTINCT FROM 'string'
                      OR char_length(part.value->>'uri') > 8192))
                  OR (part.value->>'locator' IS NOT NULL AND (
                      jsonb_typeof(part.value->'locator') IS DISTINCT FROM 'string'
                      OR char_length(part.value->>'locator') > 200))
                THEN 0
                WHEN part.value->>'kind' = 'written'
                  AND jsonb_typeof(part.value->'version'->'text_sha256') = 'string'
                  AND live.text_hash = part.value->'version'->>'text_sha256' THEN 1
                WHEN part.value->>'kind' = 'transcription'
                  AND jsonb_typeof(part.value->'version'->'text_sha256') = 'string'
                  AND live.transcript_hash = part.value->'version'->>'text_sha256' THEN 1
                WHEN part.value->>'kind' IN ('document_extraction', 'document_interpretation')
                    THEN coalesce(document.decision, 0)
                ELSE 0
            END AS decision
            FROM jsonb_array_elements(CASE
                WHEN jsonb_typeof(source.metadata->'source_evidence') = 'array'
                THEN source.metadata->'source_evidence' ELSE '[]'::jsonb END) part(value)
            LEFT JOIN LATERAL (/* canonical conversation part */) live ON true
            LEFT JOIN LATERAL (/* retained document analysis */) analysis ON live.attached
                AND part.value->>'kind' IN ('document_extraction', 'document_interpretation')
            LEFT JOIN LATERAL (
                SELECT CASE
                    WHEN source.uri COLLATE "C" NOT LIKE 'chat://%' THEN
                        CASE (/* archived Messenger attachment */)
                            WHEN 1 THEN CASE WHEN analysis.version = '{}'::jsonb OR
                                analysis.version = jsonb_strip_nulls(jsonb_build_object('size', live.attachment_size))
                                THEN 1 ELSE 0 END
                            WHEN 0 THEN 0
                            ELSE CASE WHEN (/* configured external provider */ false) THEN 2 ELSE 0 END
                        END
                    WHEN NOT live.native_published THEN 0
                    WHEN chat.file_id IS NOT NULL AND (analysis.version = '{}'::jsonb
                        OR analysis.version = jsonb_strip_nulls(jsonb_build_object('size', chat.size_bytes)))
                    THEN 1 ELSE 0
                END AS decision
                FROM (SELECT part.value->>'uri' AS uri) source
                LEFT JOIN LATERAL (/* live Chat attachment */) chat
                    ON source.uri COLLATE "C" LIKE 'chat://%'
                WHERE analysis.version IS NOT NULL AND (/* live Document delegation */ false)
            ) document ON true
        ) parts
    )
    ELSE 0
END AS decision
-- Preserve this single-row lateral result as a planning boundary. Otherwise
-- PostgreSQL duplicates the entire conversation proof for every consumer of
-- decision, including both the admitted and needs-provider aggregates.
OFFSET 0
