-- Project the maximum inherited level per principal on each path. Never expose
-- the principals to the mover, who may not be able to read all ancestors.
WITH RECURSIVE path(destination,id) AS (
 VALUES (false,$1::integer),(true,$2::integer)
 UNION ALL
 SELECT p.destination,t.parent_id FROM path p JOIN project_tasks t ON t.id=p.id
 WHERE t.parent_id IS NOT NULL AND t.deleted_at IS NULL
), ancestors AS (
 SELECT p.destination,t.owner_user_id,t.owner_agent_id,t.share_id,c.global_access,c.group_access
 FROM path p JOIN project_tasks t ON t.id=p.id JOIN share_configs c ON c.id=t.share_id
 WHERE t.deleted_at IS NULL AND c.deleted_at IS NULL
), members AS (
 SELECT m.team_id,m.user_id,NULL::integer AS agent_id FROM team_users m
 JOIN agent_groups g ON g.id=m.team_id AND g.deleted_at IS NULL
 UNION ALL
 SELECT m.team_id,NULL,m.agent_id FROM agent_teams m
 JOIN agent_groups g ON g.id=m.team_id AND g.deleted_at IS NULL
), grants AS (
 SELECT destination,owner_user_id AS user_id,owner_agent_id AS agent_id,NULL::integer AS team_id,2 AS level
 FROM ancestors
 UNION ALL
 SELECT a.destination,r.user_id,r.agent_id,r.team_id,CASE WHEN r.can_write THEN 2 ELSE 1 END
 FROM ancestors a JOIN share_grants r ON r.share_id=a.share_id
 UNION ALL
 SELECT a.destination,NULL,NULL,m.team_id,a.group_access
 FROM ancestors a JOIN members m ON m.user_id=a.owner_user_id OR m.agent_id=a.owner_agent_id
 WHERE a.group_access>0
), levels AS (
 SELECT destination,coalesce(g.user_id,m.user_id) AS uid,coalesce(g.agent_id,m.agent_id) AS aid,max(level) AS level
 FROM grants g LEFT JOIN members m ON m.team_id=g.team_id
 WHERE g.team_id IS NULL OR m.team_id IS NOT NULL
 GROUP BY 1,2,3
), policies AS (
 SELECT side.destination,coalesce(max(a.global_access),0) AS public_level
 FROM (VALUES(false),(true)) side(destination) LEFT JOIN ancestors a USING(destination)
 GROUP BY side.destination
), access AS (
 SELECT p.destination,jsonb_build_array(p.public_level,
   jsonb_agg(jsonb_build_array(l.uid,l.aid,l.level) ORDER BY l.uid,l.aid)
   FILTER(WHERE l.level>p.public_level)) AS policy
 FROM policies p LEFT JOIN levels l USING(destination)
 GROUP BY p.destination,p.public_level
)
SELECT previous.policy<>next.policy,
 encode(sha256(convert_to(jsonb_build_array($1,$2,$3::integer,$4::integer,previous.policy,next.policy)::text,'UTF8')),'hex')
FROM access previous CROSS JOIN access next WHERE NOT previous.destination AND next.destination
