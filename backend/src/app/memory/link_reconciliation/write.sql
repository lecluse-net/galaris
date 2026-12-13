WITH desired(source_item_id,target_item_id,relation_type,projection_key,confidence,suggested,metadata)
AS MATERIALIZED (
    /* source */
), retired AS (
    DELETE FROM public.memory_links l
    WHERE l.deleted_at IS NULL AND l.projection_key=ANY($2::text[])
      AND ($3::uuid IS NULL OR $3 IN (l.source_item_id,l.target_item_id))
      AND NOT EXISTS (
          SELECT FROM desired d
          WHERE (l.source_item_id,l.target_item_id,l.relation_type) =
                (d.source_item_id,d.target_item_id,d.relation_type)
      )
    RETURNING 1
), existing AS MATERIALIZED (
    SELECT l.id,d.confidence,d.suggested,d.metadata,
           (l.suggested,l.projection_version,l.metadata) IS DISTINCT FROM (d.suggested,1,d.metadata)
           -- Python and Rust sum cosine products with different rounding.
           OR CASE WHEN l.projection_key='memory.topic_maintenance'
                        AND abs(l.confidence-d.confidence)<=1e-12 THEN false
                   ELSE l.confidence IS DISTINCT FROM d.confidence END AS changed
    FROM desired d JOIN public.memory_links l
      USING(source_item_id,target_item_id,relation_type,projection_key)
    WHERE l.deleted_at IS NULL
    FOR UPDATE OF l
), repaired AS (
    UPDATE public.memory_links l
    SET confidence=e.confidence,suggested=e.suggested,projection_version=1,
        metadata=e.metadata,updated_at=now(),updated_by=$1
    FROM existing e WHERE e.id=l.id AND e.changed
    RETURNING 1
), inserted AS (
    INSERT INTO public.memory_links(id,source_item_id,target_item_id,relation_type,
        projection_key,projection_version,confidence,suggested,metadata)
    SELECT gen_random_uuid(),source_item_id,target_item_id,relation_type,
           projection_key,1,confidence,suggested,metadata FROM desired d
    WHERE NOT EXISTS (
        SELECT FROM public.memory_links l
        WHERE (l.source_item_id,l.target_item_id,l.relation_type) =
              (d.source_item_id,d.target_item_id,d.relation_type)
    )
    ON CONFLICT(source_item_id,target_item_id,relation_type) DO NOTHING
    RETURNING 1
)
SELECT (SELECT count(*) FROM desired),(SELECT count(*) FROM inserted),
       (SELECT count(*) FROM repaired),(SELECT count(*) FROM retired),
       (SELECT count(*) FROM existing WHERE NOT changed)
