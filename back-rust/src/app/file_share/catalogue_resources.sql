-- Metadata only. File content and thumbnails require a fresh provider check.
SELECT entry.id, entry.uri, coalesce(entry.descriptor->>'name','') AS name,
       coalesce(entry.descriptor->>'media_type','application/octet-stream') AS media_type,
       coalesce((entry.descriptor->>'size')::bigint,0) AS size_bytes,
       coalesce((entry.descriptor->>'is_collection')::boolean,false) AS collection
FROM public.file_catalog_entries entry
JOIN live_bindings binding ON binding.connection_id=entry.connection_id
    AND binding.agent_id=entry.agent_id AND binding.binding_stamp=entry.binding_stamp
JOIN public.memory_urls location ON location.id=entry.memory_url_id
JOIN public.memory_items node ON node.id=location.memory_node_id
    AND node.owner_agent_id=entry.agent_id AND node.deleted_at IS NULL
WHERE entry.present AND node.id=$2
  AND (entry.uri COLLATE "C" !~ '^[^:]+://(mail/)?account/[0-9]+/indexed/'
       OR ($4 AND EXISTS (
           SELECT FROM public.connections c
           LEFT JOIN public.connection_function_state local_mail
              ON local_mail.connection_id=c.id AND local_mail.capability_kind='tool'
              AND local_mail.function_name='mail_process'
           LEFT JOIN public.service_function_state global_mail
              ON global_mail.service_id=c.service_id AND global_mail.capability_kind='tool'
              AND global_mail.function_name='mail_process'
           WHERE c.id=entry.connection_id AND coalesce(
              local_mail.state, CASE local_mail.enabled WHEN true THEN 'enabled' WHEN false THEN 'disabled' END,
              global_mail.state, CASE global_mail.enabled WHEN true THEN 'enabled' WHEN false THEN 'disabled' END,
              'ask'
           ) <> 'disabled'
       )))
ORDER BY CASE WHEN entry.uri=node.primary_url THEN 0 ELSE 1 END, entry.uri
LIMIT $3
