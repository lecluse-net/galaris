(keys uuid[]) RETURNS void LANGUAGE plpgsql SET search_path = pg_catalog, public AS $$
BEGIN
    IF cardinality(keys) = 0 THEN RETURN; END IF;
    -- Serialize concurrent mutations of the same share before taking the projection snapshot.
    PERFORM id FROM share_configs WHERE id = ANY(keys) ORDER BY id FOR NO KEY UPDATE;
    WITH policies AS MATERIALIZED (
        SELECT DISTINCT unnest(keys) AS share_id
    ), sources AS MATERIALIZED (
        SELECT d.share_id, d.owner_agent_id, d.owner_user_id, c.global_access, c.group_access
        FROM policies p JOIN share_sources d USING (share_id)
        JOIN share_configs c ON c.id=p.share_id AND c.deleted_at IS NULL
    ), team_rules AS (
        SELECT d.share_id, g.team_id, g.can_write
        FROM sources d JOIN public.share_grants g USING (share_id) WHERE g.team_id IS NOT NULL
        UNION ALL
        SELECT d.share_id, m.team_id, d.group_access = 2
        FROM sources d JOIN public.agent_teams m ON m.agent_id = d.owner_agent_id WHERE d.group_access > 0
        UNION ALL
        SELECT d.share_id, m.team_id, d.group_access = 2
        FROM sources d JOIN public.team_users m ON m.user_id = d.owner_user_id WHERE d.group_access > 0
    ), live_teams AS (
        SELECT r.share_id, r.team_id, bool_or(r.can_write) AS can_write
        FROM team_rules r JOIN public.agent_groups t ON t.id = r.team_id AND t.deleted_at IS NULL
        GROUP BY r.share_id, r.team_id
    ), contributions(share_id, agent_id, user_id, can_write) AS (
        SELECT share_id, owner_agent_id, NULL::integer, true FROM sources WHERE owner_agent_id IS NOT NULL
        UNION ALL
        SELECT share_id, NULL, owner_user_id, true FROM sources WHERE owner_user_id IS NOT NULL
        UNION ALL
        SELECT g.share_id, g.agent_id, g.user_id, g.can_write
        FROM sources d JOIN public.share_grants g USING (share_id) WHERE g.team_id IS NULL
        UNION ALL
        SELECT t.share_id, a.agent_id, NULL, t.can_write FROM live_teams t JOIN public.agent_teams a USING (team_id)
        UNION ALL
        SELECT t.share_id, NULL, u.user_id, t.can_write FROM live_teams t JOIN public.team_users u USING (team_id)
        UNION ALL
        SELECT d.share_id, a.id, NULL, d.global_access = 2 FROM sources d CROSS JOIN public.agents a
        WHERE d.global_access > 0 AND a.deleted_at IS NULL
        UNION ALL
        SELECT d.share_id, NULL, u.id, d.global_access = 2 FROM sources d CROSS JOIN public.users u
        WHERE d.global_access > 0 AND u.is_active
    ), effective AS (
        SELECT c.share_id, c.agent_id, c.user_id, bool_or(c.can_write) AS can_write
        FROM contributions c
        WHERE EXISTS (SELECT FROM public.agents a WHERE a.id = c.agent_id AND a.deleted_at IS NULL)
           OR EXISTS (SELECT FROM public.users u WHERE u.id = c.user_id AND u.is_active)
        GROUP BY c.share_id, c.agent_id, c.user_id
    ), stored AS (
        SELECT e.id, e.share_id, e.agent_id, e.user_id, e.can_write
        FROM public.share_effective_access e JOIN policies p USING (share_id)
    ), delta AS (
        SELECT e.id, s.share_id, s.agent_id, s.user_id, s.can_write
        FROM effective s FULL JOIN stored e
          ON e.share_id = s.share_id AND (e.agent_id IS NULL) = (s.agent_id IS NULL)
         AND coalesce(e.agent_id,e.user_id) = coalesce(s.agent_id,s.user_id)
        WHERE e.can_write IS DISTINCT FROM s.can_write
    )
    MERGE INTO public.share_effective_access e USING delta d ON d.id = e.id
    WHEN MATCHED AND d.share_id IS NULL THEN DELETE
    WHEN MATCHED THEN UPDATE SET can_write = d.can_write
    WHEN NOT MATCHED THEN INSERT (share_id,agent_id,user_id,can_write) VALUES (d.share_id,d.agent_id,d.user_id,d.can_write);
END $$
