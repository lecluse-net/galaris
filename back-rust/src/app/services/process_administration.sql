SELECT count(*) <= 1 AS unambiguous,
       count(*) = 1 AND bool_or(
           scope.param_value = 'all' OR (scope.param_value = 'team' AND EXISTS (
               SELECT FROM public.agents launcher
               WHERE launcher.id = r.launcher_agent_id AND launcher.deleted_at IS NULL
                 AND (launcher.id = $1 OR EXISTS (
                     SELECT FROM public.agent_teams link JOIN membership team ON team.id = link.team_id
                     WHERE link.agent_id = launcher.id
                 ))
           ))
       ) AS delegated
FROM public.connections connection
JOIN public.services service ON service.id = connection.service_id AND service.code = 'process'
LEFT JOIN public.connection_params scope ON scope.connection_id = connection.id
    AND scope.param_name = 'services.management_scope'
WHERE connection.agent_id = $1 AND connection.active
