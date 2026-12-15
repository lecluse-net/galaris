-- A single snapshot for the actor, its service-local delegation and teammates.
-- Keep the rows establishing access locked through the consuming operation.
WITH actor AS MATERIALIZED (
    SELECT a.id FROM public.agents a
    JOIN public.users u ON u.id=a.user_id AND u.is_active AND NOT u.invitation_pending
    WHERE a.id=$1 AND a.deleted_at IS NULL FOR SHARE OF a,u
), accounts AS MATERIALIZED (
    SELECT c.id FROM actor a JOIN public.connections c ON c.agent_id=a.id
    JOIN public.services s ON s.id=c.service_id
    WHERE c.active AND s.code=$2 LIMIT 2 FOR SHARE OF c,s
), delegation AS MATERIALIZED (
    SELECT p.param_value AS scope FROM accounts c
    JOIN public.connection_params p ON p.connection_id=c.id AND p.param_name=$3
    WHERE (SELECT count(*) FROM accounts)=1 FOR SHARE OF p
)
SELECT d.scope, CASE WHEN d.scope='team' THEN ARRAY(
    SELECT DISTINCT peer_id FROM (
        SELECT m.peer_id FROM public.agent_team_peers m
        JOIN public.agents peer ON peer.id=m.peer_id AND peer.deleted_at IS NULL
        WHERE m.agent_id=a.id ORDER BY m.team_id,m.peer_id FOR SHARE OF m,peer
    ) locked ORDER BY peer_id
) ELSE ARRAY[]::integer[] END
FROM actor a LEFT JOIN delegation d ON true
