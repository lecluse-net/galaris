SELECT f.connection_id, f.name, coalesce(nullif(f.mime_type,''),'application/octet-stream') AS mime, s.id AS service_id, s.messenger_config->>'service' AS protocol,
       encode(sha256(convert_to(jsonb_build_array(
           s.messenger_config, s.global_params, s.connection_schema,
           (SELECT jsonb_object_agg(p.param_name,p.param_value)
            FROM public.connection_params p WHERE p.connection_id=c.id)
       )::text,'UTF8')), 'hex') AS account_stamp,
       listener.protocol_cursors#>>'{talk_live,account}' AS talk_account,
       listener.protocol_cursors->>'one_bot_archive' AS one_bot_account,
       f.external_identifier, f.remote_url, f.size_bytes,
       (SELECT value FROM public.params WHERE name='MESSENGER_CONTENT_MAX_MB') AS max_mb
FROM public.messenger_files f
JOIN public.connections c ON c.id=f.connection_id AND c.active AND c.agent_id=$1
JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL
JOIN public.services s ON s.id=c.service_id
LEFT JOIN public.messenger_listener_state listener ON listener.connection_id=c.id
    AND s.messenger_config->>'service' IN ('nextcloud_talk','one_bot')
WHERE ($2::integer IS NULL OR f.connection_id=$2) AND f.id=$4 AND f.deleted_at IS NULL
  AND nullif(s.mail_config,'null'::jsonb) IS NULL
  AND nullif(s.file_share_config,'null'::jsonb) IS NULL
  AND NOT EXISTS (SELECT FROM public.connections other
      WHERE other.agent_id=$1 AND other.service_id=s.id AND other.active AND other.id<>c.id)
  AND EXISTS (
      SELECT FROM public.messenger_message_files attachment
      CROSS JOIN LATERAL (
          SELECT jsonb_build_object('kind','attachment','message_id',attachment.message_id,'uri',$3::text) AS value
      ) part
      CROSS JOIN LATERAL (/* evidence */) live
      JOIN public.params channels ON channels.name='MESSENGER_ENABLED_CHANNELS'
      WHERE attachment.file_id=f.id AND live.attached AND live.connection_id=c.id AND live.service_id=s.id
        AND (live.archive_protocol IS DISTINCT FROM 'one_bot' OR EXISTS (
            SELECT FROM messenger_messages m WHERE m.id=attachment.message_id AND m.direction='inbound'
              AND m.metadata->>'one_bot_archive'=listener.protocol_cursors->>'one_bot_archive'
              AND m.attachments->(attachment.position::integer)->>'id'=f.external_identifier
        ))
        AND CASE WHEN s.messenger_config->>'service'='matrix' THEN live.matrix_room
                 ELSE live.archive_protocol=s.messenger_config->>'service' END
        AND CASE WHEN pg_input_is_valid(channels.value,'jsonb')
                 THEN channels.value::jsonb @> jsonb_build_array(s.messenger_config->>'service') ELSE false END
  )
