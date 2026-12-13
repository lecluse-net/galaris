WITH mapping AS (
    SELECT s.*, coalesce(nullif(s.messenger_config->'param_map'->>$2::text,''),$2) AS name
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
    SELECT * FROM jsonb_to_recordset($3) AS entries(id uuid,external_id text,display_name text)
)
INSERT INTO messenger_users AS m (id,service_id,external_id,display_name,agent_id,is_ai)
SELECT o.id,$1,o.external_id,coalesce(nullif(o.display_name,''),left(o.external_id,500)),a.agent_id,a.agent_id IS NOT NULL
FROM observed o LEFT JOIN agents a ON a.identity=o.external_id ORDER BY o.external_id
ON CONFLICT(service_id,external_id) DO UPDATE SET
    display_name=CASE WHEN excluded.display_name=excluded.external_id AND m.display_name<>'' THEN m.display_name ELSE excluded.display_name END,
    is_ai=m.is_ai OR excluded.is_ai,agent_id=coalesce(excluded.agent_id,m.agent_id),
    deleted_at=NULL,deleted_by=NULL,updated_at=now()
RETURNING id,external_id,display_name,agent_id
