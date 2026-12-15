WITH request AS (
    SELECT parts[1] AS scheme, parts[2]::uuid AS document_id, parts[4]::uuid AS attachment_id
    FROM (SELECT regexp_match(source.uri COLLATE "C",
        '^(document|data)://([0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})(/attachments/([0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}))?$'
    ) AS parts) locator
)
SELECT CASE
    WHEN acl.id IS NULL OR (request.scheme = 'data' AND d.document_format <> 'data')
        OR (alias.dataset_id IS NOT NULL AND d.document_format <> 'data') THEN 0
    WHEN d.document_format = 'dataset' THEN 2 -- A verified legacy promotion is not a read.
    WHEN request.attachment_id IS NULL THEN CASE
        WHEN d.document_format <> 'data' AND d.content_hash IS DISTINCT FROM source.digest THEN 0
        WHEN d.provider_code IS DISTINCT FROM 'native' OR d.storage_kind IS DISTINCT FROM 'text' THEN 2
        WHEN encode(sha256(convert_to(d.content, 'UTF8')), 'hex') IS NOT DISTINCT FROM source.digest
            AND source.digest IS NOT NULL THEN CASE WHEN acl.requires_source_check THEN 2 ELSE 1 END
        ELSE 0
    END
    WHEN d.document_format <> 'data' THEN CASE
        -- File Share's descriptor intentionally carries no checksum for an immutable
        -- Document attachment. Its exact parent, manifest and live file still matter.
        WHEN common_file.id IS NOT NULL THEN CASE WHEN acl.requires_source_check THEN 2 ELSE 1 END
        ELSE 0
    END
    WHEN attachment.id IS NULL THEN 0
    WHEN attachment.uri LIKE 'file://%' THEN CASE
        WHEN managed_file.id IS NULL OR attachment.uri <> 'file://' || managed_file.id::text
            OR attachment.sha256 IS DISTINCT FROM source.digest
            OR managed_file.sha256 IS DISTINCT FROM source.digest OR source.digest IS NULL THEN 0
        WHEN acl.requires_source_check OR managed_file.backend <> 'disk' THEN 2
        ELSE 1
    END
    WHEN attachment.uri LIKE 'document://' || d.id::text || '/attachments/%' THEN CASE
        WHEN common_file.id IS NULL OR (attachment.sha256 IS NOT NULL AND attachment.sha256 <> source.digest)
            THEN 0
        WHEN acl.requires_source_check THEN 2
        ELSE 1
    END
    -- Other Dataset attachments delegate to the underlying resource provider.
    ELSE 2
END AS decision,
CASE WHEN attachment.uri LIKE 'file://%' THEN managed_file.id ELSE common_file.id END AS file_id
FROM request
LEFT JOIN public.dataset_aliases alias ON request.scheme = 'document'
    AND alias.legacy_document_id = request.document_id
LEFT JOIN public.documents d ON d.id = coalesce(alias.dataset_id, request.document_id)
LEFT JOIN document_refs acl ON acl.id = d.id AND acl.node_kind = 'document'
LEFT JOIN public.dataset_attachments attachment ON d.document_format = 'data'
    AND attachment.dataset_id = d.id AND attachment.id = request.attachment_id
    AND attachment.deleted_at IS NULL
LEFT JOIN public.files managed_file ON managed_file.id = attachment.file_id
    AND managed_file.deleted_at IS NULL AND managed_file.purged_at IS NULL
    AND EXISTS (SELECT FROM public.file_agent_access rights
                WHERE rights.file_id=managed_file.id AND rights.agent_id=$1 AND rights.in_document)
LEFT JOIN LATERAL (
    SELECT f.id
    FROM public.document_attachments a
    JOIN public.file_agent_access rights ON rights.file_id=a.id AND rights.agent_id=$1 AND rights.in_document
    JOIN public.files f ON f.id = a.id AND f.backend = 'disk'
        AND f.deleted_at IS NULL AND f.purged_at IS NULL
    WHERE a.document_id = d.id AND acl.id IS NOT NULL AND request.attachment_id IS NOT NULL
      AND CASE WHEN d.document_format = 'data'
            THEN attachment.uri COLLATE "C" = 'document://' || d.id::text || '/attachments/' || a.id::text
            ELSE a.id = request.attachment_id
          END
      AND jsonb_typeof(coalesce(d.metadata->'document_attachments', '[]'::jsonb)) = 'array'
      AND EXISTS (
          SELECT FROM jsonb_array_elements(
              (CASE WHEN jsonb_typeof(d.metadata->'document_attachments') = 'array'
                    THEN d.metadata->'document_attachments' ELSE '[]'::jsonb END)
              || (CASE WHEN jsonb_typeof(d.metadata->'retained_document_attachments') = 'array'
                       THEN d.metadata->'retained_document_attachments' ELSE '[]'::jsonb END)
          ) AS manifest(item)
          WHERE item->>'id' = a.id::text AND jsonb_typeof(item->'name') = 'string'
            AND jsonb_typeof(item->'media_type') = 'string'
            AND CASE WHEN pg_input_is_valid(item->>'size_bytes', 'bigint')
                     THEN (item->>'size_bytes')::bigint >= 0 ELSE false END
            AND pg_input_is_valid(item->>'created_at', 'timestamp with time zone')
      )
    LIMIT 1
) common_file ON true
