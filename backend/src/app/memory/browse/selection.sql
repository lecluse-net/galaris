WITH criteria AS (
    SELECT c.*, timezone(c.timezone, c.target) AS wall,
           to_tsquery('simple', nullif(c.entity_prefix, '')) AS entity_query,
           CASE WHEN c.prefix IS NOT NULL THEN to_tsquery('simple', c.prefix)
                ELSE websearch_to_tsquery('simple', nullif(c.folded, '')) END AS memory_query
    FROM jsonb_to_record($2) AS c(
        now timestamptz, target timestamptz, timezone text, kinds text[], keyword text, role text,
        topic_filter uuid, contact_filter uuid, topic_context uuid, contact_context uuid,
        strict_contact boolean, contact_self boolean, direct_contact boolean,
        personal_subject boolean, exclude_temporal boolean,
        exclude_topic boolean, exclude_agent boolean, exclude_managed boolean,
        literal text, folded text, exact_id uuid, reference_ids uuid[], hybrid_identity boolean, explicit_items boolean,
        prefix text, entity_prefix text, ranked jsonb, graph_ids uuid[], recall_only boolean
    )
), document_refs AS MATERIALIZED (/* live Document graph references */),
catalogue AS MATERIALIZED (/* current file catalogue */),
visible_catalogue AS MATERIALIZED (
    SELECT entry.* FROM catalogue entry
    WHERE $6::uuid[] IS NULL OR EXISTS (
        SELECT FROM jsonb_to_recordset($7) AS checked(
            id uuid, node_id uuid, connection_id integer, binding_stamp text, uri text,
            runtime text, generation integer, service_code text, indexing_mode text, journal boolean, connected boolean,
            mail_proof text
        )
        WHERE (checked.id, checked.node_id, checked.connection_id, checked.binding_stamp,
               checked.uri, checked.runtime, checked.generation, checked.service_code, checked.indexing_mode, checked.journal, checked.connected, checked.mail_proof)
            = (entry.id, entry.node_id, entry.connection_id, entry.binding_stamp,
               entry.uri, entry.runtime, entry.generation, entry.service_code, entry.indexing_mode, entry.journal, entry.connected, entry.mail_proof)
    )
),
memory_nodes AS NOT MATERIALIZED (
    /* Memory candidates */
), candidates AS (
    -- Bind catalogue results to the verified page. A memory:// dependency
    -- can be outside that page and has its own live catalogue check.
    SELECT * FROM memory_nodes m
    WHERE m.item->>'managed_source_kind' IS DISTINCT FROM 'file_catalogue'
       OR EXISTS (SELECT FROM visible_catalogue entry WHERE entry.node_id = m.id)
    UNION ALL
    /* Document candidates */
), scoped AS (
    SELECT candidate.*, candidate.item->'temporal' AS anchor,
           c.contact_self AND candidate.id = c.contact_context
               AND (candidate.item->>'owner_agent_id')::integer = $1
               AND candidate.item->'source_managed' = 'true'::jsonb
               AND candidate.item->>'managed_source_kind' = 'messenger_contact' AS self_contact,
           CASE WHEN candidate.item->>'node_kind' = 'document' THEN
               (candidate.item->>'topic_id')::uuid END AS canonical_topic
    FROM candidates candidate CROSS JOIN criteria c
    -- Unknown evidence cannot authorize a row or influence counts and ranking.
    WHERE NOT candidate.requires_source_check
      AND (c.graph_ids IS NULL OR candidate.id = ANY(c.graph_ids))
      AND ($6::uuid[] IS NULL OR candidate.id = ANY($6))
      -- Explicit detail, history and link endpoints remain readable outside the recall window.
      AND CASE WHEN c.explicit_items THEN candidate.id = ANY(c.graph_ids) ELSE
          (candidate.item->>'valid_from' IS NULL OR (candidate.item->>'valid_from')::timestamptz <= c.now)
          AND (candidate.item->>'valid_until' IS NULL OR (candidate.item->>'valid_until')::timestamptz > c.now)
          END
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
          (c.strict_contact AND s.self_contact)
          OR EXISTS (SELECT FROM public.memory_contact_items d
              WHERE d.item_id = s.id AND d.owner_agent_id = $1 AND d.contact_item_id = c.contact_context)
          OR EXISTS (SELECT FROM public.memory_topic_contact_items link
              JOIN public.memory_topic_contact_scopes scope ON scope.id = link.scope_id
              WHERE link.item_id = s.id AND scope.owner_agent_id = $1 AND scope.contact_item_id = c.contact_context)
          OR (NOT c.strict_contact
              AND NOT EXISTS (SELECT FROM public.memory_contact_items WHERE item_id = s.id)
              AND NOT EXISTS (SELECT FROM public.memory_topic_contact_items WHERE item_id = s.id))
      ELSE true END
), potential AS (
    SELECT s.*, coalesce(c.target IS NOT NULL AND jsonb_typeof(s.anchor) = 'object', false) AS calendar_candidate,
           CASE WHEN c.ranked IS NOT NULL THEN coalesce(recall.score, 0)
                WHEN c.literal IS NULL THEN 0.1
                WHEN c.exact_id IS NOT NULL THEN (s.id = c.exact_id)::integer
                WHEN s.self_contact OR s.id = ANY(c.reference_ids) THEN 100
                ELSE s.lexical_rank END AS score
    FROM context s CROSS JOIN criteria c
    LEFT JOIN jsonb_to_recordset(c.ranked) AS recall(
        id uuid, revision integer, lock_version integer, content_hash text, fingerprint text, score integer
    ) ON recall.id = s.id
        AND recall.revision = (s.item->>'revision')::integer
        AND recall.lock_version = (s.item->>'lock_version')::integer
        AND recall.content_hash = s.item->>'content_hash'
        AND recall.fingerprint IS NOT DISTINCT FROM
            (SELECT m.semantic_fingerprint FROM public.memory_items m WHERE m.id = s.id)
    WHERE (
        (c.target IS NULL OR
         CASE WHEN c.recall_only THEN
           jsonb_typeof(s.anchor)='object'
           AND (s.anchor->>'year' IS NULL OR (s.anchor->>'year')::integer = extract(year FROM c.wall))
           AND (s.anchor->>'month' IS NULL OR (s.anchor->>'month')::integer = extract(month FROM c.wall))
           AND (s.anchor->>'day' IS NULL OR (s.anchor->>'day')::integer = extract(day FROM c.wall))
           AND (s.anchor->>'weekday' IS NULL OR (s.anchor->>'weekday')::integer = extract(isodow FROM c.wall))
           AND (s.anchor->>'hour' IS NULL OR (s.anchor->>'hour')::integer = extract(hour FROM c.wall))
           AND (s.anchor->>'minute' IS NULL OR (s.anchor->>'minute')::integer = extract(minute FROM c.wall))
         ELSE s.anchor IS NULL OR s.anchor = 'null'::jsonb END)
        AND CASE WHEN c.ranked IS NOT NULL THEN recall.id IS NOT NULL
                 WHEN c.literal IS NULL THEN true
                 WHEN c.exact_id IS NOT NULL THEN s.id = c.exact_id
                     AND (NOT c.direct_contact OR s.self_contact)
                     AND (NOT c.hybrid_identity OR s.item->'metadata'->>'memory_role' IS DISTINCT FROM 'topic')
                 ELSE s.self_contact OR s.id = ANY(c.reference_ids) OR s.lexical_match END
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
        c.recall_only IS NOT TRUE AND c.target IS NOT NULL AND jsonb_typeof(s.anchor) = 'object'
    )
)
