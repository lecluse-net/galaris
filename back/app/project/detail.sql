, parents AS (
 SELECT v.parent_id AS id,1 AS depth FROM visible v WHERE v.id=$4
 UNION ALL
 SELECT v.parent_id,p.depth+1 FROM parents p JOIN visible v ON v.id=p.id
), branch AS (
 SELECT id FROM visible WHERE id=$4
 UNION ALL
 SELECT v.id FROM branch b JOIN visible v ON v.parent_id=b.id
 JOIN project_tasks t ON t.id=v.id AND t.archived_at IS NULL
), times AS (
 SELECT e.* FROM project_time_entries e JOIN branch b ON b.id=e.task_id WHERE e.deleted_at IS NULL
)
SELECT CASE WHEN $6::boolean THEN jsonb_build_object(
 'subtasks',coalesce((SELECT jsonb_agg(jsonb_build_object(
    'id',t.id,'title',t.title,'status',s.code,'status_label',s.label,'progress',t.progress,
    'can_write',v.editable AND $7::boolean,'lock_version',t.lock_version,
    'owner_label',coalesce(nullif(u.display_name,''),u.email,nullif(trim(a.first_name||' '||a.last_name),''),a.code,'#'||coalesce(t.owner_user_id,t.owner_agent_id))
  ) ORDER BY t.due_date,t.id)
  FROM visible v JOIN project_tasks t ON t.id=v.id
  JOIN project_task_status s ON s.id=t.status_id
  LEFT JOIN users u ON u.id=t.owner_user_id AND u.is_active
  LEFT JOIN agents a ON a.id=t.owner_agent_id AND a.deleted_at IS NULL
  WHERE v.parent_id=$4 AND t.archived_at IS NULL),'[]')
) ELSE '{}'::jsonb END || jsonb_build_object(
 'ancestors',coalesce((SELECT jsonb_agg(jsonb_build_object('id',p.id,'title',t.title) ORDER BY p.depth DESC)
     FROM parents p JOIN project_tasks t ON t.id=p.id),'[]'),
 'minutes',coalesce((SELECT sum(duration_minutes) FROM times WHERE task_id=$4),0),
 'total_minutes',coalesce((SELECT sum(duration_minutes) FROM times),0),
 'time_entries',coalesce((SELECT jsonb_agg(t ORDER BY spent_on DESC) FROM times t WHERE task_id=$4),'[]'),
 'comments',coalesce((SELECT jsonb_agg(c ORDER BY created_at) FROM project_task_comments c WHERE task_id=$4 AND deleted_at IS NULL),'[]'),
 'attachments',coalesce((SELECT jsonb_agg(to_jsonb(a) || CASE WHEN f.id IS NULL THEN '{}'::jsonb ELSE
   jsonb_build_object('name',f.name,'media_type',f.media_type,'size_bytes',f.size_bytes,
     'source_task_id',f.task_id,'source_file_id',f.id) END ORDER BY a.created_at)
   FROM project_task_attachments a LEFT JOIN attachment_sources f
     ON f.id=CASE WHEN a.resource_uri ~ '^file://[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$'
       THEN substr(a.resource_uri,8)::uuid END
   WHERE a.task_id=$4 AND a.deleted_at IS NULL),'[]'),
 'events',coalesce((SELECT jsonb_agg(to_jsonb(e) #- '{changes,_receipt}' ORDER BY occurred_at DESC) FROM project_task_events e WHERE task_id=$4),'[]'),
 'topics',coalesce((SELECT jsonb_agg(jsonb_build_object('id',o.id,'title',o.title) ORDER BY o.title)
    FROM project_task_topics l JOIN topics o ON o.id=l.topic_id AND o.deleted_at IS NULL WHERE l.task_id=$4 AND $5::boolean),'[]')
)
