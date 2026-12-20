, filtered AS (
 SELECT v.*, t.due_date FROM visible v JOIN project_tasks t USING(id)
 JOIN project_task_status s ON s.id=t.status_id
 WHERE ($5::integer IS NULL OR v.id=$5)
 AND ($5 IS NOT NULL OR (
    t.archived_at IS NULL
    AND ($4->>'project_id' IS NULL OR t.project_id=($4->>'project_id')::integer)
    AND ($4->>'parent_id' IS NULL OR coalesce(v.parent_id,0)=($4->>'parent_id')::integer
      OR ($4->>'parent_id'='0' AND $4->>'project_id' IS NOT NULL AND NOT EXISTS(
        SELECT FROM project_tasks parent WHERE parent.id=v.parent_id AND parent.project_id=t.project_id AND parent.archived_at IS NULL)))
    AND (NOT coalesce(($4->>'mine')::boolean,false) OR v.owned)
    AND (NOT coalesce(($4->>'open')::boolean,false) OR s.code<>'CLOSED')
    AND ($4->>'owner_user_id' IS NULL OR t.owner_user_id=($4->>'owner_user_id')::integer)
    AND ($4->>'owner_agent_id' IS NULL OR t.owner_agent_id=($4->>'owner_agent_id')::integer)
    AND ($4->>'priority' IS NULL OR t.priority::text=$4->>'priority')
    AND ($4->>'status' IS NULL OR s.code=$4->>'status')
    AND ($4->>'tracker_id' IS NULL OR t.tracker_id=($4->>'tracker_id')::integer)
    AND ($4->>'category_id' IS NULL OR t.category_id=($4->>'category_id')::integer)
    AND ($4->>'topic_id' IS NULL OR EXISTS(
        SELECT FROM project_task_topics l JOIN topics o ON o.id=l.topic_id AND o.deleted_at IS NULL
        WHERE l.task_id=v.id AND l.topic_id=($4->>'topic_id')::uuid))
    AND ($4->>'due_before' IS NULL OR t.due_date<=($4->>'due_before')::date)
    AND ($4->>'search' IS NULL OR strpos(lower(t.title),lower($4->>'search'))>0 OR t.id::text=$4->>'search')
 ))
), page AS (
 SELECT * FROM filtered ORDER BY due_date,id LIMIT $6 OFFSET $7
), cards AS (
 SELECT p.due_date,p.id,
 (to_jsonb(t)-'share_id'-'share_kind'-'parent_id') || jsonb_build_object(
   'project_label',(SELECT label FROM projects WHERE id=t.project_id),
   'parent_id',p.parent_id,'status',s.code,'status_label',s.label,
   'can_write',p.editable AND $8::boolean,'can_manage',p.owned AND p.editable AND $8,
   'can_transfer',(p.owned AND p.editable AND $8) OR (t.project_id IS NULL AND $9::boolean AND u.id IS NULL AND a.id IS NULL),
   'can_comment',$10::boolean,'resource_uri','galaris://task/'||t.id,
   'owner_label',coalesce(nullif(u.display_name,''),u.email,nullif(trim(a.first_name||' '||a.last_name),''),a.code,'#'||coalesce(t.owner_user_id,t.owner_agent_id)),
   'has_children',EXISTS(SELECT FROM project_tasks c JOIN visible child ON child.id=c.id WHERE c.parent_id=t.id AND c.archived_at IS NULL AND c.deleted_at IS NULL),
   'relations',coalesce((
      SELECT jsonb_agg(jsonb_build_object('target_id',o.id,'title',o.title,'status',os.code,
         'start_date',o.start_date,'due_date',o.due_date,
         'relation_type',CASE WHEN r.source_task_id=t.id THEN r.relation_type::text ELSE
            CASE r.relation_type WHEN 'DUPLICATES' THEN 'DUPLICATED_BY' WHEN 'BLOCKS' THEN 'BLOCKED_BY'
            WHEN 'PRECEDES' THEN 'FOLLOWS' WHEN 'COPIED_TO' THEN 'COPIED_FROM' ELSE 'RELATED' END END) ORDER BY o.id)
      FROM project_task_relations r JOIN visible ov ON ov.id=CASE WHEN r.source_task_id=t.id THEN r.target_task_id ELSE r.source_task_id END
      JOIN project_tasks o ON o.id=ov.id JOIN project_task_status os ON os.id=o.status_id
      WHERE t.id IN (r.source_task_id,r.target_task_id) AND r.deleted_at IS NULL
   ),'[]')
 ) AS card
 FROM page p JOIN project_tasks t ON t.id=p.id JOIN project_task_status s ON s.id=t.status_id
 LEFT JOIN users u ON u.id=t.owner_user_id AND u.is_active
 LEFT JOIN agents a ON a.id=t.owner_agent_id AND a.deleted_at IS NULL
)
SELECT jsonb_build_object('items',coalesce(jsonb_agg(card ORDER BY due_date,id),'[]'),
    'total',CASE WHEN $5::integer IS NULL THEN (SELECT count(*) FROM filtered) END) FROM cards
