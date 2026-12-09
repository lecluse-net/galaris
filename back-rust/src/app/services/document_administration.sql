SELECT count(*) = 1 AND count(*) FILTER (
           WHERE coalesce(local.param_value, 'personal') COLLATE "C" IN ('personal', 'team', 'all')
       ) = 1 AS allowed
FROM public.connections connection
JOIN public.services service ON service.id = connection.service_id AND service.code = 'document'
LEFT JOIN public.connection_params local ON local.connection_id = connection.id
    AND local.param_name = 'services.management_scope'
WHERE connection.agent_id = $1 AND connection.active
