SELECT entry.id, node.id AS node_id, binding.connection_id, binding.binding_stamp, entry.uri,
       entry.runtime::text AS runtime, entry.generation, binding.service_code, binding.indexing_mode,
       binding.journal,
       -- Mail consent and the canonical projection can change during IMAP.
       -- Compare row versions only across snapshots of this same request.
       coalesce(receipt.stamp, '') AS mail_proof,
       EXISTS (SELECT FROM (SELECT entry.uri, binding.service_code AS scheme) source
               CROSS JOIN LATERAL (/* connected account binding */) dav
               WHERE dav.connection_id=entry.connection_id) AS connected
FROM public.file_catalog_entries entry
JOIN live_bindings binding ON binding.connection_id = entry.connection_id
    AND binding.agent_id = entry.agent_id AND binding.binding_stamp = entry.binding_stamp
JOIN public.memory_urls location ON location.id = entry.memory_url_id
    AND location.url COLLATE "C" = entry.uri COLLATE "C"
JOIN public.memory_items node ON node.id = location.memory_node_id
    AND node.owner_agent_id = entry.agent_id AND node.deleted_at IS NULL
    AND node.managed_source_kind = 'file_catalogue'
LEFT JOIN LATERAL (
    SELECT mail.* FROM (SELECT entry.uri, binding.service_code AS scheme) source
    CROSS JOIN LATERAL (/* Mail account binding */) mail
) receipt ON receipt.connection_id=entry.connection_id
WHERE entry.present
  AND CASE WHEN (/* requested nodes */)::uuid[] IS NULL AND NOT (/* journal only */ false) THEN true
           WHEN NOT (node.id = ANY(/* requested nodes */)) THEN false
           WHEN binding.journal THEN (/* journal descriptor */)
           ELSE NOT (/* journal only */ false) END
  AND entry.uri COLLATE "C" ~ '^[A-Za-z][A-Za-z0-9+.-]*://'
  AND lower(split_part(entry.uri COLLATE "C", '://', 1)) = binding.service_code COLLATE "C"
  AND (entry.uri COLLATE "C" !~ '^[^:]+://(mail/)?account/[0-9]+/indexed/'
       OR receipt.stamp IS NOT NULL)
