    SELECT stored.version
    FROM public.llm_document_analyses analysis
    CROSS JOIN LATERAL (
        SELECT coalesce(nullif(analysis.input->'source_version', 'null'::jsonb), '{}'::jsonb) AS version
    ) stored
    -- Parse the supplied reference, never cast the indexed analysis identity.
    WHERE analysis.id = CASE
        WHEN (part.value#>>'{version,analysis_ref}') COLLATE "C"
            ~ '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$'
        THEN (part.value#>>'{version,analysis_ref}')::uuid
    END
      AND analysis.agent_id = $1
      AND analysis.status = 'success'
      AND analysis.work_id::text COLLATE "C" = part.value#>>'{version,work_ref}'
      AND jsonb_typeof(analysis.input->'uri') = 'string'
      AND jsonb_typeof(part.value->'uri') = 'string'
      AND part.value->>'uri' <> ''
      AND (analysis.input->>'uri') COLLATE "C" = part.value->>'uri'
      AND jsonb_typeof(stored.version) = 'object'
      AND part.value->'version' = (stored.version || jsonb_build_object(
          'sha256', analysis.output->'source_sha256',
          'analysis_ref', analysis.id::text,
          'work_ref', analysis.work_id::text,
          'attestation', CASE WHEN stored.version ?| ARRAY['revision', 'etag', 'checksum', 'modified_at']
                              THEN 'provider_version' ELSE 'unknown' END
      ))
