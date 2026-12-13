-- Scan by identity, not occurrence. The HTTP limit counts admitted occurrences,
-- never rows considered before exact calendar expansion.
WITH refs AS MATERIALIZED (/* document rights */)
SELECT m.id, m.temporal, m.lock_version,
       m.source_managed OR m.node_kind <> 'memory'
           OR m.metadata->>'evidence_validator' IS NOT NULL
           OR EXISTS (SELECT FROM public.memory_sources s WHERE s.item_id=m.id
                      AND s.metadata->>'evidence_validator' IS NOT NULL) AS needs_proof,
       CASE WHEN $3::uuid[] IS NULL THEN '' ELSE m.title END AS title,
       coalesce(d.revision, m.revision) AS revision,
       CASE WHEN $3 IS NOT NULL AND $4 THEN left(m.search_text, 1200) ELSE '' END AS excerpt
FROM public.memory_items m
LEFT JOIN public.documents d ON d.id=m.id AND m.node_kind='document' AND d.deleted_at IS NULL
WHERE m.deleted_at IS NULL AND jsonb_typeof(m.temporal)='object'
  AND ($2::uuid IS NULL OR m.id > $2)
  AND ($3 IS NULL OR m.id=ANY($3))
  AND (m.valid_from IS NULL OR m.valid_from <= statement_timestamp())
  AND (m.valid_until IS NULL OR m.valid_until > statement_timestamp())
  AND m.managed_source_kind IS DISTINCT FROM 'agent'
  AND m.metadata->>'memory_role' IS DISTINCT FROM 'topic'
  AND CASE WHEN m.node_kind IN ('document','attachment','folder') THEN EXISTS (
      SELECT FROM refs WHERE refs.id=m.id AND refs.node_kind=m.node_kind
  ) ELSE m.owner_agent_id=$1 OR (m.source_managed AND m.owner_agent_id IS NULL AND m.owner_user_id IS NULL)
  END
  AND (m.node_kind <> 'document' OR (
      d.document_format NOT IN ('data','dataset','process')
      AND m.metadata->>'document_source_revision'=d.revision::text
      AND m.metadata->>'document_summary_hash'=d.summary_content_hash
      AND m.title=d.title AND m.keywords=d.keywords
  ))
ORDER BY m.id LIMIT 500
