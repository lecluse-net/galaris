SELECT s.id AS service_id, s.messenger_config->>'service' AS protocol,
       f.external_identifier, f.remote_url, f.size_bytes,
       (SELECT value FROM public.params WHERE name='MESSENGER_CONTENT_MAX_MB') AS max_mb
FROM public.messenger_files f
JOIN public.connections c ON c.id=f.connection_id AND c.active AND c.agent_id=$1
JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL
JOIN public.services s ON s.id=c.service_id
WHERE f.connection_id=$2 AND f.id=$4 AND f.deleted_at IS NULL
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
        AND CASE WHEN s.messenger_config->>'service'='matrix' THEN live.matrix_room
                 ELSE live.archive_protocol=s.messenger_config->>'service' END
        AND CASE WHEN pg_input_is_valid(channels.value,'jsonb')
                 THEN channels.value::jsonb @> jsonb_build_array(s.messenger_config->>'service') ELSE false END
  )
