WHERE (m.valid_from IS NULL OR m.valid_from <= statement_timestamp())
  AND (m.valid_until IS NULL OR m.valid_until > statement_timestamp())
  -- Private items need only their owner. Keep the document lookup independent of the current row.
  AND CASE WHEN m.node_kind IN ('document', 'attachment', 'folder')
           THEN (m.id, m.node_kind) IN (SELECT id, node_kind FROM refs)
           ELSE m.owner_agent_id=$1 OR (m.source_managed AND m.owner_agent_id IS NULL AND m.owner_user_id IS NULL)
      END
  AND m.managed_source_kind IS DISTINCT FROM 'agent'
  -- An incomplete evidence projection is not a graph node. Inspect only
  -- persisted Memory provenance, without opening any referenced source.
  AND (NOT (m.metadata ?| ARRAY['evidence_validator','source_evidence'])
       OR EXISTS (SELECT FROM public.memory_sources s WHERE s.item_id=m.id))
  AND NOT EXISTS (
      SELECT FROM public.memory_sources s WHERE s.item_id=m.id
        AND s.metadata ?| ARRAY['evidence_validator','source_evidence']
        AND CASE WHEN jsonb_typeof(s.metadata->'source_evidence')='array'
                 THEN jsonb_array_length(s.metadata->'source_evidence')=0 ELSE true END
  )
  AND (m.node_kind <> 'document' OR EXISTS (
      SELECT FROM public.documents d WHERE d.id = m.id AND d.deleted_at IS NULL
        AND d.document_format NOT IN ('data','dataset','process')
  ))
  AND (m.managed_source_kind IS DISTINCT FROM 'topic' OR EXISTS (
      SELECT FROM public.memory_links link
      JOIN public.memory_items related ON related.id = link.target_item_id AND related.deleted_at IS NULL
      WHERE link.source_item_id = m.id AND link.relation_type = 'topic_contains'
        AND NOT link.suggested AND link.deleted_at IS NULL
        AND (related.owner_agent_id = $1 OR related.id IN (
            SELECT id FROM refs WHERE node_kind = 'document'
        ))
  ))
  AND ($3::uuid IS NULL OR EXISTS (
      SELECT FROM public.memory_links link
      WHERE link.source_item_id = $3 AND link.target_item_id = m.id
        AND link.relation_type = 'topic_contains' AND NOT link.suggested AND link.deleted_at IS NULL
  ))
  AND ($4::uuid IS NULL OR EXISTS (
      SELECT FROM public.memory_contact_items d
      WHERE d.item_id = m.id AND d.owner_agent_id = $1 AND d.contact_item_id = $4
  ) OR EXISTS (
      SELECT FROM public.memory_topic_contact_items link
      JOIN public.memory_topic_contact_scopes scope ON scope.id = link.scope_id
      WHERE link.item_id = m.id AND scope.owner_agent_id = $1 AND scope.contact_item_id = $4
  ))
  AND ($5::text = '' OR m.search_vector @@ websearch_to_tsquery('simple', $5)
       OR m.title ILIKE '%' || $5 || '%' OR m.search_text ILIKE '%' || $5 || '%')
