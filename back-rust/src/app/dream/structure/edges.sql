WITH desired AS (
    SELECT DISTINCT target,relation FROM unnest($2::uuid[],$3::text[]) AS pairs(target,relation)
    WHERE target<>$1
), retired AS (
    UPDATE public.memory_links edge SET deleted_at=clock_timestamp(),updated_at=clock_timestamp()
    WHERE source_item_id=$1 AND projection_key='memory.document_structure' AND deleted_at IS NULL
      AND relation_type IN ('references','has_attachment','uses_attachment','in_folder','parent_of')
      AND NOT EXISTS (SELECT FROM desired WHERE target=edge.target_item_id AND relation=edge.relation_type)
)
INSERT INTO public.memory_links AS edge(id,source_item_id,target_item_id,relation_type,
    projection_key,projection_version,metadata)
SELECT gen_random_uuid(),$1,target,relation,'memory.document_structure',1,'{"source":"document_structure"}'
FROM desired ORDER BY target,relation
ON CONFLICT(source_item_id,target_item_id,relation_type) DO UPDATE
    SET deleted_at=NULL,deleted_by=NULL,updated_at=clock_timestamp()
    WHERE edge.projection_key='memory.document_structure' AND edge.deleted_at IS NOT NULL
