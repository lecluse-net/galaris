SELECT CASE WHEN binding.service_code = 'chat' THEN EXISTS (
    SELECT FROM (SELECT entry.uri) source
    CROSS JOIN LATERAL (/* Chat account */) chat
) ELSE EXISTS (
    -- A catalogue URI has no originating message ID. Look up only messages
    -- carrying that exact UUID, then use the same canonical room, encoded URI
    -- and account checks as for an archived conversation attachment.
    SELECT FROM public.messenger_message_files attachment
    CROSS JOIN LATERAL (
        SELECT jsonb_build_object('kind', 'attachment', 'message_id', attachment.message_id,
                                  'uri', entry.uri) AS value
    ) part
    CROSS JOIN LATERAL (/* archive part */) live
    WHERE attachment.file_id = CASE
        WHEN split_part(entry.uri, '/', -1) COLLATE "C" ~ '^[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$'
        THEN split_part(entry.uri, '/', -1)::uuid END
      AND live.connection_id = binding.connection_id AND (/* archive account */) = 1
) END
