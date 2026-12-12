WITH RECURSIVE selected AS (
    SELECT created_by, requester_work_id FROM public.lab_evaluation_runs WHERE id=$1
), lineage(id,parent,requester,depth,path) AS (
    SELECT w.id, coalesce(w.parent_id,w.source_work_id), w.requester_user_id, 0, ARRAY[w.id]
    FROM selected lab JOIN public.work w ON w.id=lab.requester_work_id
    WHERE lab.created_by IS NULL
    UNION ALL
    SELECT p.id, coalesce(p.parent_id,p.source_work_id), p.requester_user_id,
           lineage.depth+1, lineage.path || p.id
    FROM lineage JOIN public.work p ON p.id=lineage.parent
    WHERE p.id<>ALL(lineage.path)
), mission AS (
    -- Prefer the root, otherwise the nearest work with a known requester.
    SELECT requester FROM lineage WHERE requester IS NOT NULL
    ORDER BY (parent IS NULL) DESC, depth ASC LIMIT 1
)
SELECT account.id
FROM selected lab
LEFT JOIN public.work w ON lab.created_by IS NULL AND w.id=lab.requester_work_id
LEFT JOIN public.goals goal ON goal.id=w.goal_id
LEFT JOIN public.conversation_work_links link ON link.work_id=w.id
LEFT JOIN public.conversation_rounds r ON r.id=link.round_id
LEFT JOIN public.messenger_messages m ON m.id=w.messenger_message_id
JOIN public.users account ON account.id=coalesce(
    lab.created_by, (SELECT requester FROM mission), goal.requester_user_id,
    -- A shared round with no sole requester suppresses message attribution.
    CASE WHEN r.id IS NOT NULL THEN r.requester_user_id
         WHEN m.direction='inbound' THEN m.requester_user_id END
)
