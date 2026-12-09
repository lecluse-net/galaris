WITH document_refs AS MATERIALIZED (/* live Document graph references */),
choices AS (
    SELECT item.id, item.title AS label, item.managed_source_kind AS kind
    FROM public.memory_items item
    WHERE item.deleted_at IS NULL AND item.source_managed
      AND item.managed_source_kind IN ('topic', 'messenger_contact')
      AND (
          (item.node_kind NOT IN ('attachment', 'folder') AND (
              (item.owner_agent_id IS NULL AND item.owner_user_id IS NULL)
              OR (item.node_kind <> 'document' AND item.owner_agent_id = $1)
          ))
          OR EXISTS (
              SELECT FROM document_refs ref WHERE ref.id = item.id AND ref.node_kind = item.node_kind
          )
      )
      -- Normal Topic and Contact projections have no evidence validator.
      AND (item.metadata->>'evidence_validator' IS NULL OR EXISTS (
          SELECT FROM public.memory_sources source
          WHERE source.item_id = item.id AND source.metadata->>'evidence_validator' IS NULL
      ))
      AND CASE item.managed_source_kind WHEN 'topic' THEN
      -- Native classification is owned by Document, even without a Memory node.
      EXISTS (SELECT FROM document_refs doc WHERE doc.topic_id = item.topic_id)
      OR EXISTS (
          SELECT FROM public.memory_links link
          JOIN public.memory_items target ON target.id = link.target_item_id AND target.deleted_at IS NULL
          WHERE link.source_item_id = item.id AND link.relation_type = 'topic_contains'
            AND link.deleted_at IS NULL AND NOT link.suggested
            AND (target.node_kind <> 'document'
                 OR link.projection_key IS DISTINCT FROM 'memory.topic_membership')
            -- Source-owned references never gain rights from stale projection ownership.
            AND ((target.node_kind NOT IN ('document', 'attachment', 'folder')
                  AND target.owner_agent_id = $1) OR EXISTS (
                SELECT FROM document_refs ref
                WHERE ref.id = target.id AND ref.node_kind = target.node_kind
                  AND (ref.node_kind = 'document' OR target.owner_agent_id = $1)
            ))
      ) ELSE item.owner_agent_id = $1 END
), topics AS (
    SELECT id, label FROM choices WHERE kind = 'topic' ORDER BY lower(label), id LIMIT 500
), contacts AS (
    SELECT id, label FROM choices WHERE kind = 'messenger_contact' ORDER BY lower(label), id LIMIT 500
)
SELECT jsonb_build_object(
    'topics', coalesce((SELECT jsonb_agg(to_jsonb(t) ORDER BY lower(t.label), t.id) FROM topics t), '[]'::jsonb),
    'contacts', coalesce((SELECT jsonb_agg(to_jsonb(c) ORDER BY lower(c.label), c.id) FROM contacts c), '[]'::jsonb)
)
