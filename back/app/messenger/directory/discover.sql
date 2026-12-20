WITH mapping AS (
    SELECT s.id,s.global_params,coalesce(nullif(s.messenger_config->'param_map'->>$2::text,''),$2) AS name
    FROM services s WHERE s.id=$1
), accounts AS (
    SELECT c.agent_id,
        CASE WHEN s.global_params->s.name->>'forced'='true' THEN s.global_params->s.name->>'value'
             ELSE coalesce(nullif(p.param_value,''),s.global_params->s.name->>'value') END AS identity
    FROM mapping s JOIN connections c ON c.service_id=s.id
    LEFT JOIN connection_params p ON p.connection_id=c.id AND p.param_name=s.name
), agents AS (
    SELECT identity,min(agent_id) AS agent_id FROM accounts
    GROUP BY identity HAVING count(DISTINCT agent_id)=1
), observed AS (
    SELECT o.id,o.external_id,coalesce(nullif(o.display_name,''),left(o.external_id,500)) AS display_name,
           a.agent_id
    FROM jsonb_to_recordset($3) AS o(id uuid,external_id text,display_name text)
    LEFT JOIN agents a ON a.identity=o.external_id
), current_users AS MATERIALIZED (
    -- Lock in the same order as the upsert, including rows that will change.
    SELECT m.id,m.external_id,m.display_name,m.agent_id,
        m.deleted_at IS NULL AND m.deleted_by IS NULL
          AND (m.display_name=o.display_name OR (o.display_name=m.external_id AND m.display_name<>''))
          AND (o.agent_id IS NULL OR (m.is_ai AND o.agent_id=m.agent_id)) AS unchanged
    FROM observed o JOIN public.messenger_users m ON m.service_id=$1 AND m.external_id=o.external_id
    ORDER BY m.external_id FOR UPDATE OF m
), saved AS (
    INSERT INTO public.messenger_users AS m (id,service_id,external_id,display_name,agent_id,is_ai)
    SELECT o.id,$1,o.external_id,o.display_name,o.agent_id,o.agent_id IS NOT NULL
    FROM observed o
    WHERE NOT EXISTS(SELECT FROM current_users u WHERE u.external_id=o.external_id AND u.unchanged)
    ORDER BY o.external_id
    ON CONFLICT(service_id,external_id) DO UPDATE SET
        display_name=CASE WHEN excluded.display_name=excluded.external_id AND m.display_name<>''
                          THEN m.display_name ELSE excluded.display_name END,
        is_ai=m.is_ai OR excluded.is_ai,agent_id=coalesce(excluded.agent_id,m.agent_id),
        deleted_at=NULL,deleted_by=NULL,updated_at=now()
    RETURNING id,external_id,display_name,agent_id
)
SELECT id,external_id,display_name,agent_id FROM saved
UNION ALL
SELECT id,external_id,display_name,agent_id FROM current_users WHERE unchanged
