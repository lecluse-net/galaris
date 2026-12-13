DECLARE contact_senders NO SCROLL CURSOR FOR
WITH latest AS (
    SELECT DISTINCT ON (m.connection_id,m.user_id)
           m.id, m.created_at, m.connection_id AS account, m.user_id AS sender,
           coalesce(nullif(m.metadata->>'sender_display_name',''),m.user_id) AS name,
           c.service_id AS service
    FROM public.messenger_messages m
    JOIN public.connections c ON c.id=m.connection_id
    JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL
    WHERE c.agent_id=$1 AND m.direction='inbound' AND m.user_id IS NOT NULL AND m.deleted_at IS NULL
    ORDER BY m.connection_id,m.user_id,m.created_at DESC,m.id DESC
)
SELECT l.account, l.service, l.sender, l.name, s.messenger_config->>'service' AS configured,
       s.messenger_config->'param_map'->>'login' AS login_key,
       s.messenger_config->'param_map'->>'user_id' AS user_key,
       u.galaris_user_id AS local_user, coalesce(u.is_ai,false) AS ai
FROM latest l
JOIN public.services s ON s.id=l.service
LEFT JOIN public.messenger_users u ON u.service_id=l.service AND u.external_id=l.sender AND u.deleted_at IS NULL
ORDER BY l.created_at DESC,l.id DESC
