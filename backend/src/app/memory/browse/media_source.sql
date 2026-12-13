-- A memory:// dependency has the same owner, structural and evidence
-- checks as a library candidate. Search filters do not constrain its source.
SELECT CASE
    WHEN m.id = p.id THEN 0
    WHEN m.managed_source_kind='media_analysis' AND m.owner_agent_id IS DISTINCT FROM $1 THEN 0
    -- The durable hash covers the projection HTML. memory:// uses the
    -- live directory JSON, including identities and linked item count.
    WHEN m.managed_source_kind = 'messenger_contact' AND NOT proof.requires_source_check THEN 6
    WHEN m.managed_source_kind = 'messenger_contact' THEN 2
    WHEN m.content_hash IS DISTINCT FROM source.digest THEN 0
    WHEN proof.requires_source_check
      OR m.provider_code IS DISTINCT FROM 'native' OR m.content_type IS DISTINCT FROM 'text' THEN 2
    WHEN encode(sha256(convert_to(m.content, 'UTF8')), 'hex') IS DISTINCT FROM source.digest THEN 0
    WHEN m.managed_source_kind = 'file_catalogue' THEN (
        SELECT CASE WHEN bool_or(live.journal) THEN 1
                    WHEN count(*) = 0 THEN 0
                    -- Ask the regular catalogue probe about this off-page
                    -- dependency. Rebind the entire descriptor after I/O.
                    WHEN $6::uuid[] IS NULL THEN 7
                    WHEN bool_or($7::jsonb @> jsonb_build_array(to_jsonb(live))) THEN 1
                    ELSE 0 END
        FROM (/* catalogue dependency */) live
    )
    ELSE 1 END
FROM public.memory_items m
JOIN memory_nodes proof ON proof.id = m.id
WHERE m.id = CASE
    WHEN source.uri COLLATE "C" ~ '^memory://[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$'
    THEN substring(source.uri FROM 10)::uuid END
