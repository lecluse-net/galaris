-- Never store the body, summary, sharing policy or grants on the companion.
WITH changed AS (
INSERT INTO public.memory_items AS m (
    id,owner_agent_id,owner_user_id,provider_code,resource_id,content,content_hash,
    title,node_kind,media_type,content_profile_version,keywords,search_text,read_only,
    deletion_protected,valid_from,valid_until,temporal,semantic_fingerprint,metadata
)
SELECT d.id,d.owner_agent_id,d.owner_user_id,'native','','',$2,
       d.title,'document','text/html',1,d.keywords,d.search_text,true,
       d.deletion_protected,d.valid_from,d.valid_until,d.temporal,r.fingerprint,
       jsonb_build_object('document_source_revision',d.revision,
         'document_summary_hash',d.summary_content_hash,'document_content_hash',d.content_hash)
FROM jsonb_to_recordset($1) r(id uuid, fingerprint text)
JOIN (/* document sources */) d ON d.id=r.id
ORDER BY d.id
ON CONFLICT(id) DO UPDATE SET
    deleted_at=NULL,
    owner_agent_id=excluded.owner_agent_id, owner_user_id=excluded.owner_user_id,
    title=excluded.title, keywords=excluded.keywords, search_text=excluded.search_text,
    deletion_protected=excluded.deletion_protected, valid_from=excluded.valid_from,
    valid_until=excluded.valid_until, temporal=excluded.temporal,
    semantic_fingerprint=excluded.semantic_fingerprint, metadata=m.metadata||excluded.metadata,
    lock_version=m.lock_version+1, updated_at=now()
WHERE m.node_kind='document' AND m.read_only AND m.resource_id=''
  AND m.content='' AND m.provider_code='native'
  -- Only automatic retirement of a rebuildable reference clears both the
  -- search text and fingerprint. Leave attributed or historical rows alone.
  AND (m.deleted_at IS NULL OR (
       m.deleted_by IS NULL AND m.old_at IS NULL AND m.old_reason IS NULL
       AND m.search_text='' AND m.semantic_fingerprint='' AND m.size_bytes=0 AND m.content_hash=$2
       AND m.media_type='text/html' AND m.content_profile_version=1
       AND m.metadata ? 'document_source_revision'
       AND NOT m.metadata ?| ARRAY['evidence_validator','source_evidence']
       AND NOT EXISTS (SELECT FROM public.memory_sources s WHERE s.item_id=m.id)
  ))
  AND (m.deleted_at IS NOT NULL OR NOT m.metadata @> excluded.metadata OR
       (m.owner_agent_id,m.owner_user_id,m.title,m.keywords,m.search_text,m.deletion_protected,
        m.valid_from,m.valid_until,m.temporal,m.semantic_fingerprint)
       IS DISTINCT FROM
       (excluded.owner_agent_id,excluded.owner_user_id,excluded.title,excluded.keywords,
        excluded.search_text,excluded.deletion_protected,excluded.valid_from,excluded.valid_until,
        excluded.temporal,excluded.semantic_fingerprint))
RETURNING id,semantic_fingerprint
)
-- The base table still holds the pre-statement snapshot. A revision or
-- placement change with identical semantic input can reuse the same index.
SELECT c.id,c.semantic_fingerprint FROM changed c
WHERE NOT EXISTS (
    SELECT FROM public.memory_items previous
    WHERE previous.id=c.id AND previous.semantic_fingerprint=c.semantic_fingerprint
)
