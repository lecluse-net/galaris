WITH locations AS MATERIALIZED (
    SELECT p.id, recipient.id AS connection_id FROM public.connection_function_state p
    JOIN public.connections origin ON origin.id = p.connection_id
    JOIN public.connections recipient ON recipient.agent_id = origin.agent_id
         AND recipient.service_id = $2 AND recipient.singleton_key = 0
    WHERE origin.service_id = $1 AND p.capability_kind = 'tool' AND p.function_name = ANY($3::text[])
), moved AS (
    DELETE FROM public.connection_function_state p USING locations
    WHERE p.id = locations.id
    RETURNING locations.connection_id, p.function_name, p.capability_kind, p.enabled, p.state
), retained AS (
    INSERT INTO public.connection_function_state AS target (connection_id, function_name, capability_kind, enabled, state)
    SELECT connection_id, function_name, capability_kind, enabled, state FROM moved
    ON CONFLICT (connection_id, function_name, capability_kind) DO UPDATE SET state = target.state
    WHERE coalesce(target.state, CASE WHEN target.enabled THEN 'enabled' ELSE 'disabled' END)
        = coalesce(excluded.state, CASE WHEN excluded.enabled THEN 'enabled' ELSE 'disabled' END)
    RETURNING id
)
SELECT (SELECT count(*) FROM moved) <> (SELECT count(*) FROM retained)
