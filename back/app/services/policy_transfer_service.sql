WITH moved AS (
    DELETE FROM public.service_function_state
    WHERE service_id = $1 AND capability_kind = 'tool' AND function_name = ANY($3::text[])
    RETURNING function_name, capability_kind, enabled, state
), retained AS (
    INSERT INTO public.service_function_state AS target (service_id, function_name, capability_kind, enabled, state)
    SELECT $2::integer, function_name, capability_kind, enabled, state FROM moved
    ON CONFLICT (service_id, function_name, capability_kind) DO UPDATE SET state = target.state
    WHERE coalesce(target.state, CASE WHEN target.enabled THEN 'enabled' ELSE 'disabled' END)
        = coalesce(excluded.state, CASE WHEN excluded.enabled THEN 'enabled' ELSE 'disabled' END)
    RETURNING id
)
SELECT (SELECT count(*) FROM moved) <> (SELECT count(*) FROM retained)
