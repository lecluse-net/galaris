WITH forgotten AS (
    SELECT * FROM unnest($1::uuid[],$2::text[]) AS memo(id,hash)
), evidence AS (
    SELECT s.item_id,s.source_kind,s.source_ref FROM public.memory_sources s
    WHERE s.item_id=ANY($1)
    UNION
    SELECT m.item_id,m.source_kind,m.source_ref FROM public.memory_contact_items m
    WHERE ($4::uuid IS NULL OR m.contact_item_id=$4) AND m.owner_agent_id=$3 AND m.item_id=ANY($1)
    UNION
    SELECT m.item_id,m.source_kind,m.source_ref FROM public.memory_topic_contact_items m
    JOIN public.memory_topic_contact_scopes s ON s.id=m.scope_id
    WHERE ($4::uuid IS NULL OR s.contact_item_id=$4) AND s.owner_agent_id=$3 AND m.item_id=ANY($1)
)
INSERT INTO public.memory_candidates
    (id,agent_id,action,target_item_id,title,content,source_kind,source_ref,
     status,idempotency_key,metadata,reviewed_at)
SELECT gen_random_uuid(),$3,'skip',f.id,'Forgotten memory','[forgotten]',e.source_kind,e.source_ref,
       'rejected',
       encode(sha256(convert_to(format('explicit_forget:%s:%s:%s:%s',f.id,e.source_kind,e.source_ref,f.hash),'UTF8')),'hex'),
       jsonb_build_object('forget_kind','explicit','forgotten_content_hash',f.hash),statement_timestamp()
FROM evidence e JOIN forgotten f ON f.id=e.item_id
WHERE NOT EXISTS (
    SELECT FROM public.memory_candidates c
    WHERE c.target_item_id=f.id AND c.agent_id=$3 AND c.source_kind=e.source_kind
      AND c.source_ref=e.source_ref AND c.deleted_at IS NULL
)
ON CONFLICT (idempotency_key) DO NOTHING
