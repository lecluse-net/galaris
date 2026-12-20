SELECT m.id,m.owner_agent_id AS owner,m.lock_version AS version,m.content_hash,
       m.node_kind <> 'memory' OR m.deletion_protected OR m.source_managed
         OR EXISTS (SELECT FROM public.documents d WHERE d.id=m.id AND d.deleted_at IS NULL)
         AS protected,
       m.metadata->>'evidence_validator' IS NOT NULL AS live_source
FROM public.memory_items m WHERE m.id=$1 AND m.deleted_at IS NULL
