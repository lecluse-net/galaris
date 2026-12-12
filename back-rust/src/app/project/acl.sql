WITH RECURSIVE memberships AS (
 SELECT g.id FROM agent_groups g WHERE g.deleted_at IS NULL AND (
   EXISTS(SELECT FROM team_users m WHERE m.team_id=g.id AND m.user_id=$1)
   OR EXISTS(SELECT FROM agent_teams m WHERE m.team_id=g.id AND m.agent_id=$2)
 )
), direct AS (
 SELECT t.id,t.parent_id,
   COALESCE(t.owner_user_id=$1 OR t.owner_agent_id=$2,false) AS owned,
   greatest(c.global_access,grants.level,
     CASE WHEN t.owner_user_id=$1 OR t.owner_agent_id=$2 THEN 2 END,
     CASE WHEN EXISTS(SELECT FROM team_users m JOIN memberships g ON g.id=m.team_id WHERE m.user_id=t.owner_user_id)
       OR EXISTS(SELECT FROM agent_teams m JOIN memberships g ON g.id=m.team_id WHERE m.agent_id=t.owner_agent_id)
       THEN c.group_access END) AS level
 FROM project_tasks t JOIN share_configs c ON c.id=t.share_id AND c.deleted_at IS NULL
 LEFT JOIN LATERAL (
   SELECT max(CASE WHEN r.can_write THEN 2 ELSE 1 END) AS level
   FROM share_grants r WHERE r.share_id=t.share_id AND
    (r.user_id=$1 OR r.agent_id=$2 OR r.team_id IN (SELECT id FROM memberships))
 ) grants ON true
 WHERE t.deleted_at IS NULL
), tree AS (
 SELECT d.* FROM direct d WHERE d.parent_id IS NULL
 UNION ALL
 SELECT d.id,d.parent_id,d.owned,greatest(d.level,p.level)
 FROM direct d JOIN tree p ON p.id=d.parent_id
), visible AS MATERIALIZED (
 SELECT t.id,p.id AS parent_id,t.owned,t.level=2 AS editable
 FROM tree t LEFT JOIN tree p ON p.id=t.parent_id AND p.level>0
 WHERE t.level>0 OR ($3::boolean AND EXISTS(
   SELECT FROM project_tasks o WHERE o.id=t.id
   AND NOT EXISTS(SELECT FROM users WHERE id=o.owner_user_id AND is_active)
   AND NOT EXISTS(SELECT FROM agents WHERE id=o.owner_agent_id AND deleted_at IS NULL)
 ))
)
