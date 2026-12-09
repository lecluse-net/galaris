WITH reference AS (
    SELECT parts[1] AS room_locator,
           CASE WHEN parts[1] COLLATE "C" ~ '^([0-9a-fA-F]{8}(-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12}|[0-9a-fA-F]{32})$'
                THEN parts[1]::uuid END AS room_id,
           CASE WHEN pg_input_is_valid(parts[2], 'uuid') THEN parts[2]::uuid END AS attachment_id,
           NOT pg_input_is_valid(parts[2], 'uuid') AND
             parts[2] COLLATE "C" ~ '^([A-Za-z0-9/!$&''()*+,.;=@_~:-]|%[0-9A-F]{2})+$' AS legacy
    FROM regexp_match(source.uri COLLATE "C", '^chat://([^/]+)/(.+)$') ref(parts)
    WHERE parts IS NOT NULL
), active_accounts AS MATERIALIZED (
    SELECT c.id, s.id AS service_id, s.messenger_config, s.global_params, s.connection_schema,
           s.mail_config, s.file_share_config
    FROM public.connections c
    JOIN public.services s ON s.id = c.service_id AND s.code = 'chat'
    JOIN public.agents a ON a.id = c.agent_id AND a.deleted_at IS NULL
    WHERE c.agent_id = $1 AND c.active AND EXISTS (SELECT FROM reference)
    ORDER BY c.id
    LIMIT 2
), account AS (
    SELECT c.id, c.service_id, c.file_share_config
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
      AND nullif(c.mail_config, 'null'::jsonb) IS NULL
      AND CASE WHEN pg_input_is_valid(channels.value, 'jsonb') THEN
            channels.value::jsonb @> '["internal"]'::jsonb
          ELSE false END
      AND lower(CASE WHEN preference.forced AND preference.forced_value IS NOT NULL
                THEN preference.forced_value
                ELSE coalesce(nullif(local.param_value, ''), preference.forced_value,
                     nullif(c.connection_schema #>> '{params,chat.channel_enabled,default}', ''), 'true')
            END) IN ('true', '1')
), rooms AS NOT MATERIALIZED (
    SELECT room.id, account.id AS connection_id, account.service_id
    FROM reference
    CROSS JOIN account
    JOIN public.messenger_rooms room ON room.connection_id = account.id AND room.deleted_at IS NULL
    WHERE CASE WHEN reference.room_id IS NOT NULL THEN room.id = reference.room_id
               AND (nullif(account.file_share_config, 'null'::jsonb) IS NULL OR room.external_id = reference.room_locator)
          ELSE room.external_id NOT IN ('', '.', '..')
              AND room.external_id COLLATE "C" !~ '[[:cntrl:]]|^messenger:'
              AND strpos(room.external_id, '/') = 0 AND strpos(room.external_id, chr(92)) = 0
              AND room.external_id = normalize(room.external_id, NFC)
              AND room.external_id = btrim(room.external_id,
                  U&'\0009\000A\000B\000C\000D\001C\001D\001E\001F\0020\0085\00A0\1680\2000\2001\2002\2003\2004\2005\2006\2007\2008\2009\200A\2028\2029\202F\205F\3000')
              AND reference.room_locator COLLATE "C" = (
              SELECT string_agg(CASE WHEN byte BETWEEN 48 AND 57 OR byte BETWEEN 65 AND 90
                  OR byte BETWEEN 97 AND 122 OR strpos('!$&''()*+,-.;=@_~:', chr(byte)) > 0
                  THEN chr(byte) ELSE '%' || upper(lpad(to_hex(byte), 2, '0')) END, '' ORDER BY pos)
              FROM (SELECT convert_to(room.external_id, 'UTF8') AS bytes) locator
              CROSS JOIN LATERAL generate_series(0, octet_length(locator.bytes) - 1) pos
              CROSS JOIN LATERAL (SELECT get_byte(locator.bytes, pos) AS byte) b
          ) END
)
SELECT 1 AS decision, file.id AS file_id, file.size_bytes
FROM reference
JOIN public.messenger_files file ON file.id = reference.attachment_id AND file.deleted_at IS NULL
JOIN public.files stored ON stored.id = file.id AND stored.backend = 'disk'
    AND stored.deleted_at IS NULL AND stored.purged_at IS NULL
WHERE EXISTS (
    SELECT FROM public.messenger_message_files attachment
    JOIN public.messenger_messages message ON message.id = attachment.message_id
    JOIN rooms room ON room.id = message.messenger_room_id
         AND room.connection_id = message.connection_id AND room.connection_id = file.connection_id
         AND (message.service_id = room.service_id OR message.service_id IS NULL)
    WHERE attachment.file_id = file.id AND message.platform = 'internal' AND message.deleted_at IS NULL
      AND message.metadata->'conversation_output_pending' IS DISTINCT FROM 'true'::jsonb
)
UNION ALL
SELECT 2, NULL::uuid, NULL::bigint
FROM reference
WHERE reference.legacy AND EXISTS (SELECT FROM rooms)
