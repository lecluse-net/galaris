SELECT
    d.id,
    CASE WHEN search.literal IS NOT NULL THEN
        lexical.vector @@ search.memory_query
        OR strpos(lower(d.title), lower(search.literal)) > 0
        OR strpos(lower(d.search_text), lower(search.literal)) > 0
    END AS lexical_match,
    CASE WHEN search.literal IS NOT NULL THEN
        CASE WHEN search.entity_prefix IS NOT NULL AND lower(d.title) = lower(search.literal) THEN 2
             ELSE ts_rank_cd(lexical.vector, search.memory_query) END
        + CASE WHEN lexical.vector @@ search.entity_query THEN 1 ELSE 0 END
    END AS lexical_rank,
    'document'::varchar AS node_kind, d.owner_agent_id, false AS source_managed, NULL::varchar AS managed_source_kind,
    d.valid_from, d.valid_until, d.temporal AS anchor, d.keywords,
    legacy.metadata->>'memory_role' AS memory_role, d.topic_id AS canonical_topic,
    d.revision, d.lock_version, d.content_hash, d.title, d.visibility,
    d.access_count, d.last_accessed_at, d.created_at, d.updated_at,
    acl.can_write, legacy.id AS companion_id,
    acl.requires_source_check
FROM document_refs acl
JOIN public.documents d ON d.id = acl.id AND acl.node_kind = 'document'
CROSS JOIN criteria search
-- Build the weighted vector once per authorized Document and only on the
-- lexical pass. The final ranked page and vector lookup already have IDs.
CROSS JOIN LATERAL (
    SELECT CASE WHEN search.literal IS NOT NULL AND search.exact_id IS NULL
                     AND search.ranked IS NULL THEN /* folded vector */ END AS vector
    FROM (SELECT d.title, d.keywords, d.search_text) fields
    OFFSET 0
) lexical
LEFT JOIN public.memory_items companion ON companion.id = d.id
LEFT JOIN LATERAL (
    -- A retained graph node may have been classified or owned by another
    -- Agent before this revision. It cannot provide canonical metadata.
    SELECT companion.id, companion.metadata
    WHERE companion.node_kind = 'document' AND companion.deleted_at IS NULL
      AND companion.owner_agent_id IS NOT DISTINCT FROM d.owner_agent_id
      AND companion.owner_user_id IS NOT DISTINCT FROM d.owner_user_id
      AND companion.metadata->>'document_source_revision' = d.revision::text
      AND companion.metadata->>'document_summary_hash' = d.summary_content_hash
      AND companion.title = d.title AND companion.keywords = d.keywords
) legacy ON true
WHERE d.deleted_at IS NULL AND d.document_format NOT IN ('data', 'dataset', 'process')
  AND (companion.id IS NULL OR companion.node_kind = 'document')
