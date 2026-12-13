WITH existing AS (
    SELECT f.id FROM public.messenger_message_files l
    JOIN public.messenger_files f ON f.id=l.file_id
    WHERE l.message_id=$2 AND l.position=$3 AND f.connection_id=$1
      AND f.external_identifier IS NULL AND $4::text='' AND f.deleted_at IS NULL
), refreshed AS (
    UPDATE public.messenger_files SET name=$5,mime_type=$6,size_bytes=$7,kind=$8,remote_url=$9
    WHERE id IN (SELECT id FROM existing) RETURNING id
), observed AS (
    INSERT INTO public.messenger_files AS f
        (id,connection_id,external_identifier,name,mime_type,size_bytes,kind,remote_url)
    SELECT gen_random_uuid(),$1,NULLIF($4,''),$5,$6,$7,$8,$9
    WHERE NOT EXISTS(SELECT FROM existing)
    ON CONFLICT(connection_id,external_identifier) DO UPDATE
    SET name=excluded.name, mime_type=excluded.mime_type, kind=excluded.kind,
        remote_url=excluded.remote_url, size_bytes=coalesce(excluded.size_bytes,f.size_bytes)
    WHERE f.deleted_at IS NULL RETURNING id
)
INSERT INTO public.messenger_message_files(message_id,position,file_id)
SELECT $2,$3,id FROM (SELECT id FROM observed UNION ALL SELECT id FROM refreshed) files
ON CONFLICT(message_id,position) DO UPDATE SET file_id=excluded.file_id
RETURNING file_id
