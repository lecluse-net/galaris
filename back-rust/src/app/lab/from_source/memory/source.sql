WITH selected_work AS (
    SELECT w.agent_id, w.contact_memory_item_id AS contact, w.topic_id,
           w.label AS name, w.revision, w.created_at,
           jsonb_build_object('id',w.id,'label',w.label,'status',w.status,'agent_id',w.agent_id,
             'parent_id',w.parent_id,'goal_id',w.goal_id,'requester_agent_id',w.requester_agent_id,
             'ai',w.ai,'objective',w.objective,'feedback',w.feedback,'last_error',w.last_error,
             'message_platform',w.message_platform,'data',w.data,'execution_result',w.execution_result,
             'following_objective',(
                 SELECT n.objective FROM work n WHERE n.deleted_at IS NULL AND n.agent_id=w.agent_id
                   AND n.message_platform IS NOT DISTINCT FROM w.message_platform
                   AND (n.created_at,n.id)>(w.created_at,w.id)
                   AND CASE WHEN nullif(trim(w.message_group_id),'') IS NOT NULL
                       THEN n.messenger_connection_id IS NOT DISTINCT FROM w.messenger_connection_id
                            AND n.message_group_id=trim(w.message_group_id)
                       ELSE n.message_group_id IS NULL
                            AND n.data->>'conversation_id'=nullif(trim(w.data->>'conversation_id'),'') END
                 ORDER BY n.created_at,n.id LIMIT 1 FOR SHARE OF n
             )) AS work
      FROM work w
     WHERE w.id=$1 AND w.status='SUCCESS' AND w.deleted_at IS NULL
       AND w.topic_id IS NOT NULL AND w.agent_id IS NOT NULL
       AND NOT coalesce(jsonb_typeof(w.data->'objective_blocker')='string'
                        AND length(trim(w.data->>'objective_blocker'))>0,false)
     FOR SHARE OF w
), selected_round AS (
    SELECT c.agent_id, r.contact_memory_item_id, r.topic_id, 'Messenger · '||room.label,
           NULL::integer, r.created_at, NULL::jsonb
      FROM conversation_rounds r
      JOIN messenger_rooms room ON room.id=r.room_id AND room.deleted_at IS NULL
      JOIN connections c ON c.id=room.connection_id AND c.active
     WHERE r.id=$1 AND r.contact_memory_item_id IS NOT NULL AND r.topic_id IS NOT NULL
     FOR SHARE OF r,room,c
), source AS (
    SELECT * FROM selected_work
    UNION ALL SELECT * FROM selected_round
)
SELECT s.agent_id, s.contact, s.topic_id, s.name, s.revision, s.created_at, s.work,
       t.memory_item_id AS topic_item,
       jsonb_build_object('id',t.id,'title',t.title,'description',t.description,'keywords',t.keywords) AS topic
  FROM source s JOIN topics t ON t.id=s.topic_id AND t.deleted_at IS NULL
  JOIN agents a ON a.id=s.agent_id AND a.deleted_at IS NULL
 WHERE $2::integer IS NULL OR a.user_id=$2
 ORDER BY s.work IS NULL LIMIT 1 FOR SHARE OF a
