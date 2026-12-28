/* room tree */, visible AS (
    SELECT id FROM tree
    UNION
    SELECT w.id FROM public.work w
    WHERE w.agent_id=$3 AND w.deleted_at IS NULL
      AND w.status NOT IN ('SUCCESS','ERROR','PAUSE')
      AND (NOT w.paused OR (
          (w.data->'pause_reasons' @> '["user"]') IS NOT TRUE
          AND jsonb_path_exists(w.data->'pause_reasons','$[*] ? (@ like_regex "^agent:")') IS NOT TRUE
      ))
), page AS (
    SELECT /* public work */
    FROM visible v JOIN public.work w ON w.id=v.id
    ORDER BY w.created_at DESC,w.id DESC OFFSET $4 LIMIT $5
)
SELECT (SELECT count(*) FROM visible),
    coalesce(jsonb_agg(to_jsonb(p) || jsonb_build_object(
        'directly_linked',l.id IS NOT NULL,
        'topic_id',CASE WHEN l.id IS NOT NULL THEN l.topic_id ELSE p.topic_id END,
        'tree_parent_id',coalesce(parent.id,source.id)
    ) ORDER BY p.created_at DESC,p.id DESC),'[]'::jsonb)
FROM page p
LEFT JOIN linked l ON l.id=p.id
LEFT JOIN visible parent ON parent.id=p.parent_id AND parent.id<>p.id
LEFT JOIN visible source ON source.id=p.source_work_id AND source.id<>p.id
