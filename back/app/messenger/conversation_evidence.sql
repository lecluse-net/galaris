SELECT
    CASE WHEN requested.kind = 'written'
        THEN encode(sha256(convert_to(message.text, 'UTF8')), 'hex')
    END AS text_hash,
    CASE WHEN requested.kind = 'transcription' AND locator.matches
            AND jsonb_typeof(transcript.value) = 'string'
        THEN encode(sha256(convert_to(NULLIF(
            -- The same whitespace code points as Python's str.strip().
            btrim(transcript.value #>> '{}',
                U&'\0009\000A\000B\000C\000D\001C\001D\001E\001F\0020\0085\00A0\1680\2000\2001\2002\2003\2004\2005\2006\2007\2008\2009\200A\2028\2029\202F\205F\3000'),
            ''
        ), 'UTF8')), 'hex')
    END AS transcript_hash,
    coalesce(locator.matches, false) AS attached,
    service.id AS service_id,
    connection.id AS connection_id,
    file.size_bytes AS attachment_size,
    CASE WHEN room.external_id = message.room_id AND (
        (message.platform = 'one_bot' AND room.external_id COLLATE "C" ~ '^(group|direct):[A-Za-z0-9._-]+$')
        OR (message.platform = 'nextcloud_talk' AND room.external_id COLLATE "C" ~ '^[A-Za-z0-9_-]+$')
        OR (message.platform = 'telegram' AND room.external_id COLLATE "C" ~ '^-?[1-9][0-9]{0,18}$')
        OR (message.platform = 'whatsapp' AND room.external_id COLLATE "C" ~ '^([0-9]+|[A-Za-z]{2}[.](ENT[.])?[A-Za-z0-9]+)$')
    ) THEN message.platform END AS archive_protocol,
    (message.platform = 'matrix' AND room.external_id = message.room_id
        AND room.external_id COLLATE "C" ~ '^![^/[:space:][:cntrl:]]+$'
        AND strpos(room.external_id, chr(92)) = 0
        AND room.external_id = normalize(room.external_id, NFC)) AS matrix_room,
    (message.platform = 'internal'
        AND message.metadata->'conversation_output_pending' IS DISTINCT FROM 'true'::jsonb) AS native_published
FROM LATERAL (
    SELECT part.value->>'kind' AS kind,
           part.value->>'message_id' AS message_ref,
           part.value->>'uri' AS uri,
           split_part(part.value->>'uri', '/', -1) AS file_ref
) requested
JOIN public.messenger_messages message ON message.id = CASE
    WHEN char_length(requested.message_ref) = 36
        AND requested.message_ref COLLATE "C" ~ '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$'
    THEN requested.message_ref::uuid
END
JOIN public.messenger_rooms room ON room.id = message.messenger_room_id
    AND room.connection_id = message.connection_id
JOIN public.connections connection ON connection.id = room.connection_id
    AND connection.agent_id = $1 AND connection.active
LEFT JOIN public.services service ON service.id = message.service_id AND service.id = connection.service_id
LEFT JOIN public.messenger_files file ON requested.kind IN (
    'transcription', 'document_extraction', 'document_interpretation', 'attachment'
)
    AND file.id = CASE
        WHEN char_length(requested.file_ref) = 36
            AND requested.file_ref COLLATE "C" ~ '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$'
        THEN requested.file_ref::uuid
    END
    AND file.connection_id = message.connection_id AND file.deleted_at IS NULL
    AND EXISTS (
        SELECT FROM public.messenger_message_files attachment
        WHERE attachment.message_id = message.id AND attachment.file_id = file.id
    )
LEFT JOIN LATERAL (
    -- Bind the authority and provider room as well as the attachment UUID.
    -- The byte encoding matches attachment_resource_uri in the Python producer.
    SELECT requested.uri COLLATE "C" =
        service.code || '://' || (
            SELECT string_agg(CASE WHEN byte BETWEEN 48 AND 57 OR byte BETWEEN 65 AND 90
                OR byte BETWEEN 97 AND 122 OR strpos('!$&''()*+,-.;=@_~:', chr(byte)) > 0
                THEN chr(byte) ELSE '%' || upper(lpad(to_hex(byte), 2, '0')) END, '' ORDER BY pos)
            FROM generate_series(0, octet_length(room_uri.bytes) - 1) pos
            CROSS JOIN LATERAL (SELECT get_byte(room_uri.bytes, pos) AS byte) b
        ) || '/' || file.id::text AS matches
    FROM (SELECT convert_to(btrim(message.room_id,
         U&'\0009\000A\000B\000C\000D\001C\001D\001E\001F\0020\0085\00A0\1680\2000\2001\2002\2003\2004\2005\2006\2007\2008\2009\200A\2028\2029\202F\205F\3000'),
         'UTF8') AS bytes) room_uri
    WHERE file.id IS NOT NULL AND service.code COLLATE "C" ~ '^[a-z][a-z0-9+.-]*$'
      AND service.code NOT IN ('console','document','galaris','memory','messenger','workspace')
) locator ON true
LEFT JOIN LATERAL (
    SELECT message.metadata->'conversation_audio_transcripts'->(file.id::text) AS value
    WHERE requested.kind = 'transcription' AND file.id IS NOT NULL
) transcript ON true
WHERE message.deleted_at IS NULL AND room.deleted_at IS NULL
