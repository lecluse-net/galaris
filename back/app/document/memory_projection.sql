-- Internal sources for native text indexing. No grants are conveyed by this
-- selection. Every read still joins the canonical live Document ACL.
SELECT d.id,d.owner_agent_id,d.owner_user_id,d.title,d.keywords,d.search_text,
       d.media_type AS document_media_type,d.summary_media_type AS document_summary_media_type,
       d.revision,d.content,d.content_hash,d.summary_content_hash,
       coalesce(d.summary_content,'') AS summary_content,
       d.deletion_protected,d.valid_from,d.valid_until,d.temporal
FROM public.documents d
JOIN public.share_configs share ON share.id=d.share_id
    AND share.resource_kind='document' AND share.deleted_at IS NULL
WHERE d.deleted_at IS NULL AND d.storage_kind='text' AND d.content_type='text'
  AND ((d.document_format='text' AND d.media_type LIKE 'text/%')
    OR (d.document_format='mindmap' AND d.media_type='application/vnd.galaris.mindmap+json'))
  AND d.provider_code='native' AND d.content IS NOT NULL
  AND d.summary_provider_code='native'
  AND (d.summary_media_type LIKE 'text/%' OR coalesce(d.summary_content,'')='')
  AND d.summary_size_bytes=octet_length(coalesce(d.summary_content,''))
  AND (d.summary_resource_id<>'' OR coalesce(d.summary_content,'')='')
  AND jsonb_typeof(d.keywords)='array'
  AND NOT jsonb_path_exists(d.keywords,'$[*] ? (@.type() != "string")')
  AND NOT d.metadata ?| ARRAY['evidence_validator','source_evidence']
  AND NOT EXISTS (SELECT FROM public.document_sources marked WHERE marked.document_id=d.id
      AND marked.metadata ?| ARRAY['evidence_validator','source_evidence'])
  AND ((d.owner_agent_id IS NOT NULL AND d.owner_user_id IS NULL AND EXISTS (
      SELECT FROM public.agents owner WHERE owner.id=d.owner_agent_id AND owner.deleted_at IS NULL
  )) OR (d.owner_agent_id IS NULL AND d.owner_user_id IS NOT NULL AND EXISTS (
      SELECT FROM public.users owner WHERE owner.id=d.owner_user_id AND owner.is_active
  )))
