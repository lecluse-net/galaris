WITH RECURSIVE rights AS (
 SELECT share_id, CASE WHEN bool_or(can_write) THEN 2 ELSE 1 END AS level
 FROM share_effective_access WHERE user_id=$1 OR agent_id=$2 GROUP BY share_id
), accessible_projects AS (
 SELECT p.id,p.owner_user_id=$1 AS managed,r.level
 FROM projects p JOIN rights r ON r.share_id=p.share_id
 WHERE p.deleted_at IS NULL
), boundary AS (
 -- A cross-project edge can connect a visible branch to a hidden root.
 -- In that case retain the full ancestry, but never inherit across the edge.
 SELECT EXISTS (
   SELECT FROM project_tasks c JOIN project_tasks p ON p.id=c.parent_id
   WHERE c.deleted_at IS NULL AND p.deleted_at IS NULL
     AND c.project_id IS DISTINCT FROM p.project_id
 ) AS mixed
), direct AS (
 SELECT t.id,t.parent_id,t.project_id,
   COALESCE(t.owner_user_id=$1 OR t.owner_agent_id=$2,false) AS owned,
   coalesce(CASE WHEN t.project_id IS NOT NULL THEN p.level ELSE r.level END,0) AS level
 FROM project_tasks t
 LEFT JOIN accessible_projects p ON p.id=t.project_id
 LEFT JOIN rights r ON t.project_id IS NULL AND r.share_id=t.share_id
 WHERE t.deleted_at IS NULL AND (p.id IS NOT NULL OR t.project_id IS NULL OR (SELECT mixed FROM boundary))
), tree AS (
 SELECT d.* FROM direct d WHERE d.parent_id IS NULL
 UNION ALL
 SELECT d.id,CASE WHEN p.level>0 THEN d.parent_id END,d.project_id,d.owned,
   CASE WHEN d.project_id IS NULL AND p.project_id IS NULL THEN greatest(d.level,p.level) ELSE d.level END
 FROM direct d JOIN tree p ON p.id=d.parent_id
), visible AS MATERIALIZED (
 SELECT t.id,t.parent_id,t.owned,t.level=2 AS editable
 FROM tree t
 WHERE t.level>0 OR (t.project_id IS NULL AND $3::boolean AND EXISTS(
   SELECT FROM project_tasks o WHERE o.id=t.id
   AND NOT EXISTS(SELECT FROM users WHERE id=o.owner_user_id AND is_active)
   AND NOT EXISTS(SELECT FROM agents WHERE id=o.owner_agent_id AND deleted_at IS NULL)
 ))
)
