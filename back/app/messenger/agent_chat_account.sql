WITH active_accounts AS MATERIALIZED (
    SELECT c.id, s.id AS service_id, s.messenger_config, s.global_params, s.connection_schema
    FROM public.connections c
    JOIN public.services s ON s.id = c.service_id AND s.code = 'chat'
    JOIN public.agents a ON a.id = c.agent_id AND a.deleted_at IS NULL
    WHERE c.agent_id = $1 AND c.active
    ORDER BY c.id
    LIMIT 2
)
SELECT c.id, c.service_id
FROM active_accounts c
CROSS JOIN LATERAL (
    SELECT coalesce((SELECT p.value FROM public.params p
                     WHERE p.name = 'MESSENGER_ENABLED_CHANNELS'), '["internal"]') AS value
) channels
CROSS JOIN LATERAL (
    SELECT nullif(c.global_params #>> '{chat.channel_enabled,value}', '') AS forced_value,
           c.global_params #>> '{chat.channel_enabled,forced}' = 'true' AS forced
) preference
LEFT JOIN public.connection_params local ON local.connection_id = c.id
    AND local.param_name = 'chat.channel_enabled'
WHERE (SELECT count(*) FROM active_accounts) = 1
  AND c.messenger_config->>'service' = 'internal'
  AND CASE WHEN pg_input_is_valid(channels.value, 'jsonb') THEN
        channels.value::jsonb @> '["internal"]'::jsonb
      ELSE false END
  AND lower(CASE WHEN preference.forced AND preference.forced_value IS NOT NULL
            THEN preference.forced_value
            ELSE coalesce(nullif(local.param_value, ''), preference.forced_value,
                 nullif(c.connection_schema #>> '{params,chat.channel_enabled,default}', ''), 'true')
        END) IN ('true', '1')
