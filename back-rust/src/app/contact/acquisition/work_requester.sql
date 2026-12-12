WITH RECURSIVE lineage(id,parent,requester,depth,path) AS (
    SELECT w.id, coalesce(w.parent_id,w.source_work_id), w.requester_user_id, 0, ARRAY[w.id]
    FROM public.work w
    WHERE w.id=$1 AND w.agent_id=$2 AND w.deleted_at IS NULL
    UNION ALL
    SELECT p.id, coalesce(p.parent_id,p.source_work_id), p.requester_user_id,
           lineage.depth+1, lineage.path || p.id
    FROM lineage JOIN public.work p ON p.id=lineage.parent
    WHERE p.id<>ALL(lineage.path)
), mission AS (
    SELECT requester FROM lineage WHERE requester IS NOT NULL
    ORDER BY (parent IS NULL) DESC, depth ASC LIMIT 1
)
SELECT coalesce((SELECT requester FROM mission),goal.requester_user_id,
    CASE WHEN r.id IS NOT NULL THEN r.requester_user_id
         WHEN m.direction='inbound' THEN m.requester_user_id END)
FROM lineage l JOIN public.work w ON w.id=l.id
LEFT JOIN public.goals goal ON goal.id=w.goal_id
LEFT JOIN public.conversation_work_links link ON link.work_id=w.id
LEFT JOIN public.conversation_rounds r ON r.id=link.round_id
LEFT JOIN public.messenger_messages m ON m.id=w.messenger_message_id
WHERE l.depth=0
