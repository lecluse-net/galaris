SELECT e.connection_id,e.binding_stamp,e.uri,e.generation,e.file_sha256,
       e.fingerprint_version,e.source_version,e.descriptor,b.journal,
       service.messenger_config->>'service' AS protocol, service.id AS service_id,
       receipt.stamp AS mail_stamp
FROM public.file_catalog_entries e
JOIN live_bindings b ON b.connection_id=e.connection_id AND b.agent_id=e.agent_id AND b.binding_stamp=e.binding_stamp
JOIN public.connections connection ON connection.id=b.connection_id
JOIN public.services service ON service.id=connection.service_id
JOIN public.agents agent ON agent.id=e.agent_id AND agent.deleted_at IS NULL
JOIN public.memory_urls u ON u.id=e.memory_url_id AND u.url=e.uri
JOIN public.memory_items node ON node.id=u.memory_node_id AND node.owner_agent_id=e.agent_id AND node.deleted_at IS NULL
LEFT JOIN LATERAL (
    SELECT mail.* FROM (
        SELECT replace(e.uri,'://mail/account/', '://account/') AS uri,b.service_code AS scheme,
               CASE WHEN starts_with(e.uri,b.service_code||'://mail/account/') THEN 'mail/' ELSE '' END AS mail_prefix
    ) source CROSS JOIN LATERAL (/* mail binding */) mail
) receipt ON receipt.connection_id=e.connection_id
WHERE e.present AND ($3::uuid IS NULL OR e.id=$3) AND node.id=$2 AND split_part(e.uri,'://',1)=b.service_code
AND coalesce((e.descriptor->>'is_collection')::boolean,false)=false
AND CASE WHEN e.uri COLLATE "C" ~ '^[^:]+://(mail/)?account/[0-9]+/indexed/'
    THEN receipt.stamp IS NOT NULL
    ELSE (SELECT count(*) FROM public.connections active
          WHERE active.agent_id=e.agent_id AND active.service_id=service.id AND active.active)=1 END
ORDER BY CASE WHEN e.uri=node.primary_url THEN 0 ELSE 1 END, e.uri
LIMIT 1
