m.node_kind='memory' AND m.provider_code='native' AND m.content_type='text'
AND m.deleted_at IS NULL AND jsonb_typeof(m.keywords)='array'
AND NOT jsonb_path_exists(m.keywords,'$[*] ? (@.type() != "string")')
AND NOT m.metadata ?| ARRAY['evidence_validator','source_evidence']
AND NOT EXISTS (
    SELECT FROM public.memory_sources marked WHERE marked.item_id=m.id
    AND marked.metadata ?| ARRAY['evidence_validator','source_evidence']
)
AND (
    (m.media_type='text/html' AND m.content_profile_version=1
     AND m.content IS NOT NULL AND char_length(m.content) <= 100000)
    OR (m.media_type='application/json' AND m.managed_source_kind='messenger_contact'
        AND m.content IS NULL AND m.content_profile_version IS NULL
        AND char_length(m.search_text) <= 100000)
)
AND (
    (m.owner_agent_id IS NOT NULL AND EXISTS (
        SELECT FROM public.agents owner WHERE owner.id=m.owner_agent_id AND owner.deleted_at IS NULL
    ) AND (
        (NOT m.source_managed AND m.media_type='text/html')
        OR (m.source_managed AND m.managed_source_kind='messenger_contact' AND m.media_type='application/json')
        OR (m.source_managed AND m.media_type='text/html' AND m.owner_user_id IS NULL
            AND m.metadata->>'projection_version'='2'
            AND m.metadata->>'agent_id'=m.owner_agent_id::text
            AND m.metadata->>'source_kind'=m.managed_source_kind
            AND (
                (m.managed_source_kind='agent' AND m.managed_source_ref='agent:'||m.owner_agent_id::text
                    AND EXISTS (SELECT FROM public.agents a
                        WHERE a.id=m.owner_agent_id AND a.memory_item_id=m.id AND a.deleted_at IS NULL))
                OR (m.managed_source_kind IN ('goal','goal_cycle') AND EXISTS (
                    SELECT FROM public.goals g
                    JOIN public.documents d ON d.id=g.tracking_document_id AND d.owner_agent_id=g.agent_id
                        AND d.deletion_protected AND d.deleted_at IS NULL AND d.content IS NOT NULL AND d.media_type='text/html'
                    WHERE g.id=CASE WHEN pg_input_is_valid(m.metadata->>'goal_id','uuid')
                        THEN (m.metadata->>'goal_id')::uuid END
                      AND g.agent_id=m.owner_agent_id AND g.deleted_at IS NULL AND (
                          (m.managed_source_kind='goal' AND m.managed_source_ref='goal:'||g.id::text
                              AND g.memory_item_id=m.id AND g.revision::text=m.metadata->>'source_revision')
                          OR (m.managed_source_kind='goal_cycle' AND EXISTS (
                              SELECT FROM public.goal_cycles c WHERE c.memory_item_id=m.id AND c.goal_id=g.id
                                AND m.managed_source_ref='goal-cycle:'||c.id::text
                                AND c.status::text=m.metadata->>'status'
                                AND c.id IN (SELECT newer.id FROM public.goal_cycles newer
                                    WHERE newer.goal_id=g.id ORDER BY newer.sequence DESC,newer.id DESC LIMIT 100)
                          ))
                      )
                ))
            )
        )
    ))
    OR (m.source_managed AND m.managed_source_kind='topic' AND m.media_type='text/html'
        AND m.owner_agent_id IS NULL AND m.owner_user_id IS NULL
        AND m.managed_source_ref='topic:'||m.topic_id::text AND EXISTS (
            SELECT FROM public.topics t WHERE t.id=m.topic_id AND t.memory_item_id=m.id
            AND t.deleted_at IS NULL AND t.title=m.title
        ))
)
AND (NOT m.source_managed OR (m.read_only AND EXISTS (
    SELECT FROM public.memory_sources s WHERE s.item_id=m.id
        AND s.source_kind=m.managed_source_kind AND s.source_ref=m.managed_source_ref
        AND s.content_hash=m.content_hash AND s.excerpt=left(m.search_text,8000)
        AND s.metadata->'managed_projection'='true'::jsonb
)))
