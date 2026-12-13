WITH RECURSIVE rights AS (
 SELECT share_id, CASE WHEN can_write THEN 2 ELSE 1 END AS level
 FROM share_effective_access WHERE user_id=$1 OR agent_id=$2
), accessible_projects AS (
 SELECT p.id,p.owner_user_id=$1 AS managed,r.level
 FROM projects p JOIN rights r ON r.share_id=p.share_id
 WHERE p.deleted_at IS NULL
), direct AS (
 SELECT t.id,t.parent_id,t.project_id,
   COALESCE(t.owner_user_id=$1 OR t.owner_agent_id=$2,false) AS owned,
   coalesce(CASE WHEN t.project_id IS NOT NULL THEN p.level ELSE r.level END,0) AS level
 FROM project_tasks t
 LEFT JOIN accessible_projects p ON p.id=t.project_id
 LEFT JOIN rights r ON t.project_id IS NULL AND r.share_id=t.share_id
 WHERE t.deleted_at IS NULL
), tree AS (
 SELECT d.* FROM direct d WHERE d.parent_id IS NULL
 UNION ALL
 SELECT d.id,d.parent_id,d.project_id,d.owned,
   CASE WHEN d.project_id IS NULL AND p.project_id IS NULL THEN greatest(d.level,p.level) ELSE d.level END
 FROM direct d JOIN tree p ON p.id=d.parent_id
), visible AS MATERIALIZED (
 SELECT t.id,p.id AS parent_id,t.owned,t.level=2 AS editable
 FROM tree t LEFT JOIN tree p ON p.id=t.parent_id AND p.level>0
 WHERE t.level>0 OR (t.project_id IS NULL AND $3::boolean AND EXISTS(
   SELECT FROM project_tasks o WHERE o.id=t.id
   AND NOT EXISTS(SELECT FROM users WHERE id=o.owner_user_id AND is_active)
   AND NOT EXISTS(SELECT FROM agents WHERE id=o.owner_agent_id AND deleted_at IS NULL)
 ))
)
