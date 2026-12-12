WITH RECURSIVE visible AS (
    SELECT g.id,g.parent_goal_id,c.id AS category_id,
           row_number() OVER (ORDER BY
               CASE WHEN $4 THEN sort.key END DESC NULLS LAST,
               CASE WHEN NOT $4 THEN sort.key END ASC NULLS LAST,
               lower(g.title),g.id) AS position
    FROM public.goals g
    JOIN public.agents a ON a.id=g.agent_id AND a.deleted_at IS NULL
    JOIN public.documents d ON d.id=g.tracking_document_id AND d.owner_agent_id=g.agent_id
        AND d.deletion_protected AND d.deleted_at IS NULL AND d.content IS NOT NULL AND d.media_type='text/html'
    LEFT JOIN public.agents r ON r.id=g.referrer_agent_id AND r.deleted_at IS NULL
    LEFT JOIN public.goal_categories c ON c.id=g.category_id AND c.deleted_at IS NULL AND c.created_by=$1
    CROSS JOIN LATERAL (SELECT lower(CASE WHEN $3 THEN concat_ws(' ',a.first_name,a.last_name)
                                         ELSE g.title END) AS key) sort
    WHERE g.deleted_at IS NULL AND ($2 OR (a.user_id=$1 AND (g.referrer_agent_id IS NULL OR r.user_id=$1)))
), tree AS (
    SELECT v.id,CASE WHEN v.parent_goal_id IS NULL THEN v.category_id END AS category_id,
           ARRAY[v.position] AS path
    FROM visible v WHERE NOT EXISTS (SELECT FROM visible p WHERE p.id=v.parent_goal_id)
    UNION ALL
    SELECT v.id,t.category_id,t.path || v.position
    FROM visible v JOIN tree t ON t.id=v.parent_goal_id
), filtered AS (
    SELECT v.id,t.category_id,t.path,c.label,g.status
    FROM visible v
    JOIN public.goals g ON g.id=v.id
    JOIN public.agents a ON a.id=g.agent_id
    JOIN public.documents d ON d.id=g.tracking_document_id
    LEFT JOIN public.agents r ON r.id=g.referrer_agent_id AND r.deleted_at IS NULL
    LEFT JOIN tree t ON t.id=v.id
    LEFT JOIN public.goal_categories c ON c.id=t.category_id
    WHERE ($5::int IS NULL OR g.agent_id=$5)
      AND ($6::text IS NULL OR g.status::text=$6)
      AND ($7::boolean IS NULL OR g.is_weekly_retrospective=$7)
      AND CASE WHEN $8::int IS NOT NULL THEN t.category_id=$8 ELSE NOT $9 OR t.category_id IS NULL END
      AND NOT EXISTS (
          SELECT FROM unnest($10::text[]) pattern WHERE NOT EXISTS (
              SELECT FROM unnest(ARRAY[g.title,g.description,d.title,d.search_text,
                  a.first_name,a.last_name,a.code,a.job_title,g.referrer_display_name,
                  g.referrer_user_id,g.referrer_platform,r.first_name,r.last_name,r.code,r.job_title]::text[]) field
              WHERE field ILIKE pattern
          )
      )
), page AS (
    SELECT * FROM filtered ORDER BY label IS NULL,lower(label),label,category_id,path NULLS LAST,id
    OFFSET $11 LIMIT $12
)
SELECT ARRAY(SELECT id FROM page ORDER BY label IS NULL,lower(label),label,category_id,path NULLS LAST,id),
       coalesce((SELECT jsonb_object_agg(id,category_id) FROM page),'{}'::jsonb),
       jsonb_build_object('total',count(*),'summary',jsonb_build_object(
           'active',count(*) FILTER (WHERE status='ACTIVE'),
           'paused',count(*) FILTER (WHERE status='PAUSED'),
           'completed',count(*) FILTER (WHERE status='COMPLETED'),
           'errors',count(*) FILTER (WHERE status='ERROR'),
           'total_cost',coalesce((
               SELECT sum((CASE WHEN c.work_finished_at IS NULL THEN coalesce(w.cost,c.work_cost)
                                ELSE c.work_cost END)+c.judge_cost)
               FROM public.goal_cycles c JOIN filtered f ON f.id=c.goal_id
               LEFT JOIN public.work w ON w.id=c.work_id AND w.deleted_at IS NULL
           ),0)),
           'tracking_llm_configured',EXISTS(
               SELECT FROM public.params p JOIN public.llm_profiles profile ON profile.id::text=trim(p.value)
               JOIN public.llms m ON m.id=profile.decision_llm_id AND m.deleted_at IS NULL
               WHERE p.name='llm_profile_id' AND (m.primary_capability='decision' OR m.service_capabilities ? 'decision')
           ))
FROM filtered
