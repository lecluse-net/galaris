FROM public.agents a
JOIN public.agents actor ON actor.id=$2 AND actor.deleted_at IS NULL
WHERE a.id=$1 AND a.deleted_at IS NULL
  AND octet_length(coalesce(a.job_description,''))+octet_length(coalesce(a.personality,''))<=8000000
