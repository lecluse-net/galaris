WITH live_bindings AS MATERIALIZED (
    SELECT c.id AS connection_id, c.agent_id, s.code::text AS service_code,
           encode(sha256(convert_to(jsonb_build_array(
               s.file_share_config, s.global_params, s.connection_schema, s.mcp_config,
               params.snapshot
           )::text, 'UTF8')), 'hex') AS binding_stamp,
           coalesce(
               coalesce(local_mail.state, CASE local_mail.enabled WHEN true THEN 'enabled' WHEN false THEN 'disabled' END),
               coalesce(global_mail.state, CASE global_mail.enabled WHEN true THEN 'enabled' WHEN false THEN 'disabled' END),
               'ask'
           ) <> 'disabled' AS mail_allowed, indexing.mode AS indexing_mode
    FROM public.connections c
    JOIN public.services s ON s.id = c.service_id
    CROSS JOIN LATERAL (
        SELECT jsonb_object_agg(p.param_name, p.param_value) AS snapshot,
               max(nullif(p.param_value, '')) FILTER (WHERE p.param_name = 'services.fileindexing') AS indexing_override
        FROM public.connection_params p
        WHERE p.connection_id = c.id
    ) params
    CROSS JOIN LATERAL (
        SELECT nullif(s.global_params #>> '{services.fileindexing,value}', '') AS indexing_value,
               s.global_params #>> '{services.fileindexing,forced}' AS force_flag
    ) global_indexing
    CROSS JOIN LATERAL (
        SELECT CASE
          WHEN global_indexing.force_flag IS NOT NULL
               AND NOT pg_input_is_valid(global_indexing.force_flag, 'boolean') THEN NULL
          WHEN global_indexing.force_flag::boolean IS TRUE
               AND global_indexing.indexing_value IS NOT NULL THEN global_indexing.indexing_value
          ELSE coalesce(params.indexing_override, global_indexing.indexing_value,
               nullif(s.connection_schema #>> '{params,services.fileindexing,default}', ''), 'known_uris')
        END AS mode
    ) indexing
    LEFT JOIN public.connection_function_state local_mail
        ON local_mail.connection_id = c.id AND local_mail.capability_kind = 'tool'
        AND local_mail.function_name = 'mail_process'
    LEFT JOIN public.service_function_state global_mail
        ON global_mail.service_id = s.id AND global_mail.capability_kind = 'tool'
        AND global_mail.function_name = 'mail_process'
    WHERE c.agent_id = $1 AND c.active AND indexing.mode IN ('known_uris', 'recursive')
)
SELECT entry.id, node.id AS node_id, binding.connection_id, binding.binding_stamp, entry.uri,
       entry.runtime::text AS runtime, entry.generation, binding.service_code, binding.indexing_mode
FROM public.file_catalog_entries entry
JOIN live_bindings binding ON binding.connection_id = entry.connection_id
    AND binding.agent_id = entry.agent_id AND binding.binding_stamp = entry.binding_stamp
JOIN public.memory_urls location ON location.id = entry.memory_url_id
    AND location.url COLLATE "C" = entry.uri COLLATE "C"
JOIN public.memory_items node ON node.id = location.memory_node_id
    AND node.owner_agent_id = entry.agent_id AND node.deleted_at IS NULL
    AND node.managed_source_kind = 'file_catalogue'
WHERE entry.present
  AND entry.uri COLLATE "C" ~ '^[A-Za-z][A-Za-z0-9+.-]*://'
  AND lower(split_part(entry.uri COLLATE "C", '://', 1)) = binding.service_code COLLATE "C"
  AND (entry.uri COLLATE "C" !~ '^[^:]+://(mail/)?account/[0-9]+/indexed/'
       OR ($5::boolean AND binding.mail_allowed))
