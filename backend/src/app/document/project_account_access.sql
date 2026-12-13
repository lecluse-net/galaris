WITH live_memberships AS MATERIALIZED (
    SELECT t.id FROM team_users m JOIN agent_groups t ON t.id = m.team_id
    WHERE m.user_id = $1 AND t.deleted_at IS NULL
), docs AS MATERIALIZED (
    SELECT d.share_id, d.owner_user_id, d.owner_agent_id, c.global_access, c.group_access
    FROM documents d JOIN share_configs c ON c.id = d.share_id
    WHERE c.resource_kind = 'document' AND d.deleted_at IS NULL AND c.deleted_at IS NULL
      AND (c.global_access > 0 OR c.group_access > 0 OR d.owner_user_id = $1 OR EXISTS (
          SELECT FROM share_grants g WHERE g.share_id = d.share_id
             AND (g.user_id = $1 OR g.team_id IN (SELECT id FROM live_memberships))
      ))
), contributions AS (
    SELECT share_id, true AS can_write FROM docs WHERE owner_user_id = $1
    UNION ALL SELECT share_id, global_access = 2 FROM docs WHERE global_access > 0
    UNION ALL
    SELECT g.share_id, g.can_write FROM share_grants g JOIN docs d USING (share_id)
    WHERE g.user_id = $1 OR g.team_id IN (SELECT id FROM live_memberships)
    UNION ALL
    SELECT share_id, group_access = 2 FROM docs d WHERE group_access > 0 AND (
        EXISTS (SELECT FROM team_users m JOIN live_memberships t ON t.id = m.team_id
                WHERE m.user_id = d.owner_user_id)
        OR EXISTS (SELECT FROM agent_teams m JOIN live_memberships t ON t.id = m.team_id
                   WHERE m.agent_id = d.owner_agent_id)
    )
), desired AS (
    SELECT share_id, bool_or(can_write) AS can_write FROM contributions GROUP BY share_id
), stored AS (
    SELECT e.id, e.share_id, e.can_write FROM share_effective_access e JOIN share_configs c ON c.id = e.share_id
    WHERE e.user_id = $1 AND c.resource_kind = 'document'
), delta AS (
    SELECT e.id, d.share_id, d.can_write FROM desired d FULL JOIN stored e USING (share_id)
    WHERE d.can_write IS DISTINCT FROM e.can_write
)
MERGE INTO share_effective_access e USING delta d ON d.id = e.id
WHEN MATCHED AND d.share_id IS NULL THEN DELETE
WHEN MATCHED THEN UPDATE SET can_write = d.can_write
WHEN NOT MATCHED THEN INSERT (share_id, user_id, can_write) VALUES (d.share_id, $1, d.can_write)
