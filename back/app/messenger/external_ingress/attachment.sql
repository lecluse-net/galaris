-- Each batch has distinct (message, position) and provider keys. An empty
-- provider key names only the existing file at this exact message position.
WITH incoming AS MATERIALIZED (
    SELECT n, (item->>'message')::uuid AS message, (item->>'position')::integer AS position,
           -- Preserve the complete descriptor in messenger_messages.attachments.
           -- Only the catalogue columns have fixed widths. An opaque provider
           -- ID cannot be shortened without risking a false match.
           CASE WHEN char_length(item->>'id') <= 512 THEN nullif(item->>'id','') END AS external,
           left(item->>'name',512) AS name, left(item->>'mime',255) AS mime,
           (item->>'size')::bigint AS size_bytes, item->>'kind' AS kind, item->>'url' AS url,
           gen_random_uuid() AS proposed
    FROM jsonb_array_elements($2::jsonb) WITH ORDINALITY AS files(item,n)
), known AS MATERIALIZED (
    SELECT i.n, f.id, i.name, i.mime, i.kind, i.url,
           CASE WHEN i.external IS NULL THEN i.size_bytes
                ELSE coalesce(i.size_bytes,f.size_bytes) END AS size_bytes
    FROM incoming i
    JOIN public.messenger_message_files l ON l.message_id=i.message AND l.position=i.position
    JOIN public.messenger_files f ON f.id=l.file_id AND f.connection_id=$1 AND f.deleted_at IS NULL
      AND f.external_identifier IS NOT DISTINCT FROM i.external
    ORDER BY f.id FOR NO KEY UPDATE OF f
), refreshed AS (
    UPDATE public.messenger_files f
    SET name=k.name, mime_type=k.mime, size_bytes=k.size_bytes, kind=k.kind, remote_url=k.url
    FROM known k WHERE f.id=k.id AND (f.name,f.mime_type,f.size_bytes,f.kind,f.remote_url)
        IS DISTINCT FROM (k.name,k.mime,k.size_bytes,k.kind,k.url)
), observed AS (
    INSERT INTO public.messenger_files AS f
        (id,connection_id,external_identifier,name,mime_type,size_bytes,kind,remote_url)
    SELECT i.proposed,$1,i.external,i.name,i.mime,i.size_bytes,i.kind,i.url
    FROM incoming i WHERE NOT EXISTS (SELECT FROM known k WHERE k.n=i.n)
    ORDER BY i.external
    ON CONFLICT(connection_id,external_identifier) DO UPDATE
    SET name=excluded.name, mime_type=excluded.mime_type, kind=excluded.kind,
        remote_url=excluded.remote_url, size_bytes=coalesce(excluded.size_bytes,f.size_bytes)
    WHERE f.deleted_at IS NULL RETURNING f.id,f.external_identifier
), resolved AS (
    SELECT n,id FROM known
    UNION ALL
    SELECT i.n,o.id FROM incoming i JOIN observed o
      ON i.external=o.external_identifier OR i.proposed=o.id
), linked AS (
    INSERT INTO public.messenger_message_files AS l(message_id,position,file_id)
    SELECT i.message,i.position,r.id FROM incoming i JOIN resolved r USING(n)
    ON CONFLICT(message_id,position) DO UPDATE SET file_id=excluded.file_id
    WHERE l.file_id IS DISTINCT FROM excluded.file_id
)
SELECT id FROM resolved ORDER BY n
