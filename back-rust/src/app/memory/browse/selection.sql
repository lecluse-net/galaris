WITH criteria AS (
    SELECT c.*, timezone(c.timezone, c.target) AS wall
    FROM jsonb_to_record($2) AS c(
        now timestamptz, target timestamptz, timezone text, kinds text[], keyword text, role text,
        topic_filter uuid, contact_filter uuid, topic_context uuid, contact_context uuid,
        strict_contact boolean, personal_subject boolean, exclude_temporal boolean,
        exclude_topic boolean, exclude_agent boolean, exclude_managed boolean
    )
), document_refs AS MATERIALIZED (/* live Document graph references */),
catalogue AS MATERIALIZED (/* current file catalogue */),
visible_catalogue AS MATERIALIZED (
    SELECT entry.* FROM catalogue entry
    WHERE $6::uuid[] IS NULL OR EXISTS (
        SELECT FROM jsonb_to_recordset($7) AS checked(
            id uuid, node_id uuid, connection_id integer, binding_stamp text, uri text,
            runtime text, generation integer, service_code text, indexing_mode text
        )
        WHERE (checked.id, checked.node_id, checked.connection_id, checked.binding_stamp,
               checked.uri, checked.runtime, checked.generation, checked.service_code, checked.indexing_mode)
            = (entry.id, entry.node_id, entry.connection_id, entry.binding_stamp,
               entry.uri, entry.runtime, entry.generation, entry.service_code, entry.indexing_mode)
    )
),
candidates AS (
    /* Memory candidates */
    UNION ALL
    /* Document candidates */
), scoped AS (
    SELECT candidate.*, candidate.item->'temporal' AS anchor,
           CASE WHEN candidate.item->>'node_kind' = 'document' THEN
               (candidate.item->>'topic_id')::uuid END AS canonical_topic
    FROM candidates candidate CROSS JOIN criteria c
    WHERE ($6::uuid[] IS NULL OR (candidate.id = ANY($6) AND NOT candidate.requires_source_check))
      AND (candidate.item->>'valid_from' IS NULL OR (candidate.item->>'valid_from')::timestamptz <= c.now)
      AND (candidate.item->>'valid_until' IS NULL OR (candidate.item->>'valid_until')::timestamptz > c.now)
      AND (NOT c.exclude_managed OR NOT (candidate.item->>'source_managed')::boolean)
      AND (NOT c.exclude_topic OR candidate.item->'metadata'->>'memory_role' IS DISTINCT FROM 'topic')
      AND (NOT c.exclude_agent OR candidate.item->>'managed_source_kind' IS DISTINCT FROM 'agent')
), context AS (
    SELECT s.*
    FROM scoped s CROSS JOIN criteria c
    WHERE CASE
      WHEN c.topic_context IS NOT NULL AND c.contact_context IS NOT NULL THEN EXISTS (
          SELECT FROM public.memory_topic_contact_items link
          JOIN public.memory_topic_contact_scopes scope ON scope.id = link.scope_id
          WHERE link.item_id = s.id AND scope.owner_agent_id = $1
            AND scope.topic_item_id = c.topic_context AND scope.contact_item_id = c.contact_context
      )
      WHEN c.topic_context IS NOT NULL THEN
          EXISTS (SELECT FROM public.memory_links link
              WHERE link.source_item_id = c.topic_context AND link.target_item_id = s.id
                AND link.relation_type = 'topic_contains' AND NOT link.suggested AND link.deleted_at IS NULL
                AND (s.item->>'node_kind' <> 'document'
                     OR link.projection_key IS DISTINCT FROM 'memory.topic_membership'))
          OR EXISTS (SELECT FROM public.topics topic
              WHERE topic.memory_item_id = c.topic_context AND topic.id = s.canonical_topic
                AND topic.deleted_at IS NULL)
      WHEN c.contact_context IS NOT NULL THEN
          EXISTS (SELECT FROM public.memory_contact_items d
              WHERE d.item_id = s.id AND d.owner_agent_id = $1 AND d.contact_item_id = c.contact_context)
          OR EXISTS (SELECT FROM public.memory_topic_contact_items link
              JOIN public.memory_topic_contact_scopes scope ON scope.id = link.scope_id
              WHERE link.item_id = s.id AND scope.owner_agent_id = $1 AND scope.contact_item_id = c.contact_context)
          OR (NOT c.strict_contact
              AND NOT EXISTS (SELECT FROM public.memory_contact_items WHERE item_id = s.id)
              AND NOT EXISTS (SELECT FROM public.memory_topic_contact_items WHERE item_id = s.id))
      ELSE true END
), potential AS (
    SELECT s.*, coalesce(c.target IS NOT NULL AND jsonb_typeof(s.anchor) = 'object', false) AS calendar_candidate
    FROM context s CROSS JOIN criteria c
    WHERE (
        (c.target IS NULL OR s.anchor IS NULL OR s.anchor = 'null'::jsonb)
        AND (NOT c.exclude_temporal OR s.anchor IS NULL OR s.anchor = 'null'::jsonb)
        AND (cardinality(c.kinds) = 0 OR s.item->>'node_kind' = ANY(c.kinds))
        AND (c.keyword IS NULL OR s.item->'keywords' @> jsonb_build_array(c.keyword))
        AND (c.role IS NULL
             OR (c.role = 'experience' AND s.item->'metadata'->>'memory_role' = 'experience')
             OR (c.role = 'ordinary' AND s.item->'metadata'->>'memory_role' IS DISTINCT FROM 'experience'))
        AND (c.topic_filter IS NULL
             OR EXISTS (SELECT FROM public.memory_links link
                        WHERE link.source_item_id = c.topic_filter AND link.target_item_id = s.id
                          AND link.relation_type = 'topic_contains' AND NOT link.suggested AND link.deleted_at IS NULL
                          AND (s.item->>'node_kind' <> 'document'
                               OR link.projection_key IS DISTINCT FROM 'memory.topic_membership'))
             OR EXISTS (SELECT FROM public.topics topic
                        WHERE topic.memory_item_id = c.topic_filter AND topic.id = s.canonical_topic
                          AND topic.deleted_at IS NULL))
        AND (c.contact_filter IS NULL
             OR EXISTS (SELECT FROM public.memory_contact_items membership
                        WHERE membership.item_id = s.id AND membership.owner_agent_id = $1
                          AND membership.contact_item_id = c.contact_filter)
             OR EXISTS (SELECT FROM public.memory_topic_contact_items membership
                        JOIN public.memory_topic_contact_scopes scope ON scope.id = membership.scope_id
                        WHERE membership.item_id = s.id AND scope.owner_agent_id = $1
                          AND scope.contact_item_id = c.contact_filter))
        AND (NOT c.personal_subject OR (
            s.item->>'node_kind' = 'memory' AND (s.item->>'owner_agent_id')::integer = $1
            AND EXISTS (SELECT FROM public.memory_links link
                JOIN public.memory_items contact ON contact.id = link.target_item_id
                WHERE link.source_item_id = s.id AND link.target_item_id = c.contact_context
                  AND link.relation_type = 'fact_subject' AND link.projection_key = 'atomic_fact'
                  AND link.created_by_agent_id = $1 AND NOT link.suggested AND link.deleted_at IS NULL
                  AND contact.owner_agent_id = $1 AND contact.managed_source_kind = 'messenger_contact'
                  AND contact.deleted_at IS NULL)
        ))
    ) OR (
        c.target IS NOT NULL AND jsonb_typeof(s.anchor) = 'object'
    )
)
