WITH memberships AS (SELECT team_id FROM team_users WHERE user_id = :member_id)
SELECT id FROM share_configs WHERE resource_kind = 'document' AND global_access > 0
UNION
SELECT share_id FROM documents WHERE owner_user_id = :member_id
UNION
SELECT d.share_id FROM documents d JOIN share_grants g USING (share_id)
WHERE g.user_id = :member_id OR g.team_id IN (SELECT team_id FROM memberships)
UNION
SELECT d.share_id FROM documents d JOIN share_configs c ON c.id = d.share_id
WHERE c.group_access > 0 AND (
    d.owner_agent_id IN (SELECT agent_id FROM agent_teams JOIN memberships USING (team_id))
    OR d.owner_user_id IN (SELECT user_id FROM team_users JOIN memberships USING (team_id))
)
UNION
SELECT e.share_id FROM share_effective_access e JOIN share_configs c ON c.id = e.share_id
WHERE e.user_id = :member_id AND c.resource_kind = 'document'
