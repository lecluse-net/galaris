WITH account AS MATERIALIZED (
    SELECT c.id FROM public.connections c
    JOIN public.services s ON s.id=c.service_id AND s.code='topic'
    JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL
    JOIN public.users u ON u.id=a.user_id AND u.is_active AND NOT u.invitation_pending
    WHERE c.agent_id=$1 AND c.active
    ORDER BY c.id LIMIT 1 FOR SHARE OF a,u,c,s
)
