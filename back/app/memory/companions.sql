WITH subjects AS MATERIALIZED (
    SELECT id::text AS source_ref, title,
           CASE WHEN $1::text='folder' THEN jsonb_build_object('folder_id',id)
                ELSE '{}'::jsonb END AS metadata
    FROM unnest($4::uuid[],$5::text[]) AS s(id,title)
), existing AS MATERIALIZED (
    SELECT m.id, m.managed_source_ref AS source_ref,
           m.node_kind=$1 AND m.source_managed AND m.deleted_at IS NULL AND m.deleted_by IS NULL
           AND m.owner_agent_id IS NOT DISTINCT FROM $2 AND m.owner_user_id IS NOT DISTINCT FROM $3
           AND m.title=s.title AND ($1<>'folder' OR m.metadata=s.metadata) AS unchanged
    FROM public.memory_items m JOIN subjects s ON s.source_ref=m.managed_source_ref
    WHERE m.managed_source_kind=$1 ORDER BY m.id FOR UPDATE OF m
), written AS (
    INSERT INTO public.memory_items AS m(
        id,node_kind,owner_agent_id,owner_user_id,title,resource_id,content,
        content_type,media_type,content_profile_version,content_hash,metadata,
        source_managed,read_only,deletion_protected,managed_source_kind,managed_source_ref)
    SELECT gen_random_uuid(),$1,$2,$3,s.title,gen_random_uuid()::text,'','text','text/html',1,
           $6,s.metadata,true,true,true,$1,s.source_ref
    FROM subjects s WHERE NOT EXISTS (
        SELECT FROM existing e WHERE e.source_ref=s.source_ref AND e.unchanged
    )
    ORDER BY s.source_ref
    ON CONFLICT(managed_source_kind,managed_source_ref) DO UPDATE
    SET owner_agent_id=excluded.owner_agent_id,owner_user_id=excluded.owner_user_id,
        title=excluded.title,deleted_at=NULL,deleted_by=NULL,
        metadata=CASE WHEN m.node_kind='folder' THEN excluded.metadata ELSE m.metadata END
    WHERE m.node_kind=excluded.node_kind AND m.source_managed
    RETURNING managed_source_ref::uuid, id
)
SELECT source_ref::uuid, id FROM existing WHERE unchanged
UNION ALL SELECT * FROM written
