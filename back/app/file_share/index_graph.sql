WITH confirmed AS MATERIALIZED (
    SELECT id,source_id,target_id FROM public.resource_index_links
    WHERE state='confirmed' AND relation='same_order'
), endpoints AS (
    SELECT s.id, d.id AS node
    FROM public.resource_index_sources s
    JOIN public.documents d ON d.id=s.source_key AND d.content_hash=s.fingerprint
    WHERE s.source_kind='document' AND s.uri=concat('document://',d.id)
    UNION ALL
    SELECT s.id, a.memory_item_id
    FROM public.resource_index_sources s
    JOIN public.file_aliases alias ON alias.id=s.source_key AND alias.uri=s.uri
    JOIN public.files f ON f.id=alias.file_id AND f.sha256=s.fingerprint
        AND f.deleted_at IS NULL AND f.purged_at IS NULL
    JOIN public.document_attachments a ON a.active AND a.id=f.id
        AND alias.uri=concat('document://',a.document_id,'/attachments/',a.id)
    JOIN refs ON refs.node_kind='document' AND refs.id=a.document_id
    WHERE s.source_kind='attachment'
    UNION ALL
    SELECT s.id, u.memory_node_id
    FROM public.resource_index_sources s
    JOIN public.file_catalog_entries e ON e.id=s.source_key AND e.present AND e.agent_id=$1
        AND e.uri=s.uri AND e.source_version=s.fingerprint
    JOIN public.memory_urls u ON u.id=e.memory_url_id AND u.url=e.uri
    WHERE s.source_kind='file'
)
SELECT l.id, a.node AS source_item_id, b.node AS target_item_id
FROM confirmed l
JOIN endpoints a ON a.id=l.source_id
JOIN endpoints b ON b.id=l.target_id
JOIN eligible x ON x.id=a.node
JOIN eligible y ON y.id=b.node
WHERE a.node<>b.node
