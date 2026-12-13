WITH active AS MATERIALIZED (
    SELECT c.id, c.service_id
    FROM public.connections c
    JOIN public.services s ON s.id = c.service_id AND s.code = 'console'
    JOIN public.agents a ON a.id = c.agent_id AND a.deleted_at IS NULL
    WHERE c.agent_id = $1 AND c.active
    ORDER BY c.id
    LIMIT 2
)
SELECT c.id AS connection_id, encode(sha256(convert_to((
    SELECT jsonb_agg(jsonb_build_array(
        field.name, s.connection_schema #> ARRAY['params', field.name],
        s.global_params -> field.name, p.param_value
    ) ORDER BY field.name COLLATE "C")
    FROM unnest(ARRAY['host', 'port', 'username', 'private_key',
                      'private_key_passphrase', 'known_host_key']) AS field(name)
    LEFT JOIN public.connection_params p ON p.connection_id = c.id AND p.param_name = field.name
)::text, 'UTF8')), 'hex') AS stamp
FROM active c
JOIN public.services s ON s.id = c.service_id
WHERE (SELECT count(*) FROM active) = 1
