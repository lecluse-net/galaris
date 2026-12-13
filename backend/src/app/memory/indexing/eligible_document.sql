m.node_kind='document' AND m.deleted_at IS NULL AND d.id IS NOT NULL
AND m.read_only AND m.provider_code='native' AND m.resource_id='' AND m.content=''
AND m.media_type='text/html' AND m.content_profile_version=1
AND m.owner_agent_id IS NOT DISTINCT FROM d.owner_agent_id
AND m.owner_user_id IS NOT DISTINCT FROM d.owner_user_id
AND m.title=d.title AND m.keywords=d.keywords AND m.search_text=d.search_text
AND m.metadata->>'document_source_revision'=d.revision::text
AND m.metadata->>'document_content_hash'=d.content_hash
AND m.metadata->>'document_summary_hash'=d.summary_content_hash
AND NOT m.metadata ?| ARRAY['evidence_validator','source_evidence']
AND NOT EXISTS (
    SELECT FROM public.memory_sources marked WHERE marked.item_id=m.id
    AND marked.metadata ?| ARRAY['evidence_validator','source_evidence']
)
