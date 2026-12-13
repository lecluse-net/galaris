-- Select accounts, never credentials. Neither an ordinary text reference
-- nor a Service alone warrants contacting an identity provider. All results still pass
-- the live journal and Document provenance checks after the identity probe.
WITH evidence AS (
    SELECT s.metadata FROM public.memory_sources s
    JOIN public.memory_items m ON m.id=s.item_id AND m.deleted_at IS NULL
    WHERE (m.owner_agent_id=$1 OR (m.source_managed AND m.owner_agent_id IS NULL AND m.owner_user_id IS NULL))
      AND ($2::uuid IS NULL OR m.id=$2) AND (NOT $3 OR NOT m.source_managed)
      AND s.metadata->>'evidence_validator'='conversation'
    UNION ALL
    SELECT s.metadata FROM public.document_sources s
    JOIN (/* document rights */) acl ON acl.id=s.document_id AND acl.node_kind='document'
    WHERE s.metadata->>'evidence_validator'='conversation'
), references_to_files AS (
    SELECT part->>'uri' AS uri FROM evidence e
    CROSS JOIN LATERAL jsonb_array_elements(CASE WHEN jsonb_typeof(e.metadata->'source_evidence')='array'
        THEN e.metadata->'source_evidence' ELSE '[]'::jsonb END) part
    WHERE part->>'kind' IN ('document_extraction','document_interpretation')
    UNION ALL
    SELECT entry.uri FROM (/* catalogue bindings */) entry
    WHERE NOT $3 AND ($2::uuid IS NULL OR entry.node_id=$2)
)
SELECT DISTINCT file.connection_id, connection.service_id, service.messenger_config->>'service'
FROM references_to_files source
JOIN public.messenger_files file ON file.id=CASE
    WHEN split_part(source.uri,'/',-1) COLLATE "C" ~ '^[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$'
    THEN split_part(source.uri,'/',-1)::uuid END
JOIN public.connections connection ON connection.id=file.connection_id AND connection.agent_id=$1
JOIN public.services service ON service.id=connection.service_id
WHERE file.connection_id=ANY($4::integer[]) AND file.deleted_at IS NULL
  AND split_part(source.uri,'://',1)=service.code
