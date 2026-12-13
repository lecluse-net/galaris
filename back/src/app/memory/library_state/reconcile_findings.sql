WITH policies AS (
    SELECT f.id, f.status, f.details,
           CASE WHEN f.kind = 'aging' THEN $3::integer::double precision
                ELSE $2::double precision END AS threshold,
           CASE WHEN f.kind = 'aging' THEN
               primary_item.deleted_at IS NULL AND primary_item.old_at IS NULL
               AND coalesce(primary_item.updated_at, primary_item.created_at)
                   <= statement_timestamp() - $3::integer * interval '24 hours'
               ELSE coalesce(f.score >= $2::double precision, false)
           END AS matches,
           (CASE f.kind WHEN 'aging' THEN $4::boolean
                        WHEN 'contradiction' THEN $5::boolean
                        ELSE true END)
               AND primary_item.deleted_at IS NULL AND primary_item.revision = f.primary_revision
               AND (f.related_item_id IS NULL OR (
                   related_item.deleted_at IS NULL AND related_item.revision = f.related_revision
               )) AS can_reopen
    FROM public.memory_findings f
    JOIN public.memory_items primary_item ON primary_item.id = f.primary_item_id
    LEFT JOIN public.memory_items related_item ON related_item.id = f.related_item_id
    WHERE primary_item.owner_agent_id = $1 AND primary_item.deleted_at IS NULL
      AND f.status IN ('pending', 'obsolete') AND f.primary_item_id = ANY($6::uuid[])
      AND (f.related_item_id IS NULL OR (
          related_item.owner_agent_id = $1 AND f.related_item_id = ANY($6::uuid[])
      ))
    ORDER BY f.id
    FOR UPDATE OF f
), decisions AS (
    SELECT id, threshold,
           CASE WHEN status = 'pending' AND NOT matches THEN 'obsolete'
                WHEN status = 'obsolete' AND details->>'obsolete_reason' = 'policy_threshold'
                     AND matches AND can_reopen THEN 'pending'
                ELSE status END AS status
    FROM policies
)
UPDATE public.memory_findings f
SET threshold = d.threshold, status = d.status,
    resolved_at = CASE WHEN f.status = d.status THEN f.resolved_at
                       WHEN d.status = 'obsolete' THEN statement_timestamp()
                       ELSE NULL END,
    details = CASE WHEN f.status = d.status THEN f.details
                   WHEN d.status = 'obsolete'
                       THEN f.details || jsonb_build_object('obsolete_reason', 'policy_threshold')
                   ELSE f.details - 'obsolete_reason' END
FROM decisions d
WHERE f.id = d.id AND (f.status <> d.status OR f.threshold <> d.threshold)
