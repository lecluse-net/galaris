WITH policies AS MATERIALIZED (
    -- Include references to the archived team as well as an outgoing owner's
    -- legacy group access, even if its membership row has already been removed.
    SELECT d.share_id FROM public.documents d JOIN public.share_grants g USING (share_id)
    WHERE g.team_id = $1
    UNION
    SELECT d.share_id FROM public.documents d JOIN public.share_configs c ON c.id = d.share_id
    WHERE c.group_access > 0 AND (
        d.owner_agent_id IN (SELECT agent_id FROM public.agent_teams WHERE team_id = $1)
        OR d.owner_user_id IN (SELECT user_id FROM public.team_users WHERE team_id = $1)
        OR d.owner_user_id = $2::integer
        OR d.owner_agent_id = $3::integer
    )
