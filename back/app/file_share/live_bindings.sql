WITH live_bindings AS MATERIALIZED (
    SELECT c.id AS connection_id, c.agent_id, s.code::text AS service_code,
           coalesce(s.code = 'chat' OR (
               s.messenger_config->>'service' IN ('matrix','one_bot',/* polling protocols */'telegram','whatsapp')
               AND nullif(s.mail_config, 'null'::jsonb) IS NULL
               AND nullif(s.file_share_config, 'null'::jsonb) IS NULL
           ), false) AS journal,
           encode(sha256(convert_to(jsonb_build_array(
               s.file_share_config, s.global_params, s.connection_schema, s.mcp_config,
               params.snapshot
           )::text, 'UTF8')), 'hex') AS binding_stamp,
           indexing.mode AS indexing_mode /* admission locals */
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
    WHERE c.agent_id = $1 AND c.active AND indexing.mode IN ('known_uris', 'recursive')
)
