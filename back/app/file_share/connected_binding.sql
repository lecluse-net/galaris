-- Authorize only a uniquely active file account. Never send Mail or
-- Messenger resources to file transports, even when both share one Service code.
SELECT c.id AS connection_id, encode(sha256(convert_to(jsonb_build_array(
    s.file_share_config, s.global_params, s.connection_schema, s.mcp_config,
    params.snapshot
)::text, 'UTF8')), 'hex') AS stamp /* connection values */
FROM public.connections c
JOIN public.services s ON s.id=c.service_id
/* active agent */
CROSS JOIN LATERAL (
    SELECT jsonb_object_agg(p.param_name,p.param_value) AS snapshot
    FROM public.connection_params p WHERE p.connection_id=c.id
) params
CROSS JOIN LATERAL (
    SELECT split_part(ltrim(substring(source.uri FROM strpos(source.uri,'://') + 3), '/'), '/', 1) AS name
) prefix
WHERE c.agent_id=$1 AND c.active AND s.code=source.scheme
  AND (s.file_share_config->>'service' IN (/* sharing protocols */'samba' /* metadata only */) /* signed protocols */)
  AND s.code NOT IN ('console','chat','image','mail','file','galaris','document','data',
                     'http','https','memory','workspace','processus','messenger')
  AND nullif(s.mail_config,'null'::jsonb) IS NULL
  AND NOT EXISTS (SELECT FROM public.connections other
      WHERE other.agent_id=c.agent_id AND other.service_id=c.service_id AND other.active AND other.id<>c.id)
  AND (nullif(s.messenger_config, 'null'::jsonb) IS NULL OR (
      prefix.name COLLATE "C" ~ '^[A-Za-z0-9._-]+$'
      AND NOT EXISTS (SELECT FROM public.messenger_rooms room
          WHERE room.connection_id=c.id AND room.external_id=prefix.name)
  ))
