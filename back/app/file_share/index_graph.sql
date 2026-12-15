, documents AS MATERIALIZED (
    SELECT id FROM (/* document rights */) rights WHERE node_kind='document'
), visible AS (
    SELECT s.id,s.content_id,s.source_key,s.uri,s.fingerprint,d.id AS node,
           NULL::text AS binding, NULL::integer AS generation
    FROM public.resource_index_sources s
    JOIN public.documents d ON d.id=s.source_key AND d.content_hash=s.fingerprint
    JOIN documents visible ON visible.id=d.id
    WHERE s.source_kind='document'
      AND s.uri=concat(CASE WHEN d.document_format='data' THEN 'data://' ELSE 'document://' END,d.id)
    UNION ALL
    SELECT s.id,s.content_id,s.source_key,s.uri,s.fingerprint,a.memory_item_id,NULL,NULL
    FROM public.resource_index_sources s
    JOIN public.file_aliases alias ON alias.id=s.source_key AND alias.uri=s.uri
    JOIN public.files f ON f.id=alias.file_id AND f.sha256=s.fingerprint
        AND f.deleted_at IS NULL AND f.purged_at IS NULL
    JOIN public.file_agent_access rights ON rights.file_id=f.id AND rights.agent_id=$1 AND rights.in_document
    JOIN public.document_attachments a ON a.active AND a.id=f.id
        AND alias.uri=concat('document://',a.document_id,'/attachments/',a.id)
    JOIN documents visible ON visible.id=a.document_id
    WHERE s.source_kind='attachment'
    UNION ALL
    SELECT s.id,s.content_id,s.source_key,s.uri,s.fingerprint,u.memory_node_id,e.binding_stamp,e.generation
    FROM public.resource_index_sources s
    JOIN public.file_catalog_entries e ON e.id=s.source_key AND e.present AND e.agent_id=$1
        AND e.uri=s.uri AND e.source_version=s.fingerprint
    JOIN live_bindings b ON b.connection_id=e.connection_id AND b.binding_stamp=e.binding_stamp
    JOIN public.memory_urls u ON u.id=e.memory_url_id AND u.url=e.uri
    WHERE s.source_kind='file'
      AND ($4 OR e.uri COLLATE "C" !~ '^[^:]+://(mail/)?account/[0-9]+/indexed/')
)
SELECT l.id,to_jsonb(a) AS source,to_jsonb(b) AS target
FROM public.resource_index_links l
JOIN visible a ON a.id=l.source_id
JOIN visible b ON b.id=l.target_id
WHERE l.state='confirmed' AND l.relation='same_order' AND a.node<>b.node
  AND (a.node=ANY($2) OR b.node=ANY($2))
ORDER BY l.id LIMIT $3
