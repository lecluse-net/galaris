-- Matrix, OneBot and Talk construct their clients locally. For canonical UUIDs
-- MessengerFacade.stored_attachment_resource reads the journal, not history
-- or the remote byte stream. The caller has matched the agent, connection,
-- message, room, attachment UUID and encoded URI in conversation_evidence.
SELECT CASE
    WHEN live.attached
        AND service.code NOT IN ('chat', 'file', 'data', 'mail', 'http', 'https', 'image', 'processus')
        AND CASE WHEN kind.protocol = 'matrix' THEN live.matrix_room
        AND jsonb_typeof(service.messenger_config #> '{settings,homeserver}') = 'string'
        AND rtrim(service.messenger_config #>> '{settings,homeserver}', '/') <> ''
        AND nullif(mapping.identity_name, '') IS NOT NULL
        AND (nullif(identity_value.param_value, '') IS NOT NULL
            OR (service.connection_schema->'params' ? mapping.identity_name
                AND mapping.identity_name NOT IN ('services.management_scope','services.work_delegation_scope')
                AND jsonb_typeof(service.global_params->mapping.identity_name->'value') = 'string'
                AND service.global_params->mapping.identity_name->>'value' <> ''))
        ELSE live.archive_protocol=kind.protocol
             AND (/* local archive accounts */ '[]'::jsonb) @> jsonb_build_array(live.connection_id) END
        AND CASE WHEN pg_input_is_valid(channels.value, 'jsonb')
            THEN channels.value::jsonb @> jsonb_build_array(kind.protocol) ELSE false END
        AND NOT EXISTS (
            SELECT FROM public.connections other
            WHERE other.agent_id = $1 AND other.service_id = service.id
              AND other.active AND other.id <> live.connection_id
        )
    THEN 1 ELSE 0 END
FROM public.services service
CROSS JOIN LATERAL (SELECT service.messenger_config->>'service' AS protocol) kind
CROSS JOIN LATERAL (
    SELECT service.messenger_config #>> '{param_map,user_id}' AS identity_name
) mapping
LEFT JOIN public.connection_params identity_value
    ON identity_value.connection_id = live.connection_id
    AND identity_value.param_name = mapping.identity_name
LEFT JOIN public.params channels ON channels.name = 'MESSENGER_ENABLED_CHANNELS'
WHERE service.id = live.service_id AND kind.protocol IN ('matrix','one_bot','nextcloud_talk','telegram','whatsapp')
    AND nullif(service.mail_config, 'null'::jsonb) IS NULL
    AND nullif(service.file_share_config, 'null'::jsonb) IS NULL
