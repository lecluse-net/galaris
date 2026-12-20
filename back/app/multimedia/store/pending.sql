FROM public.multimedia_generations g
WHERE g.checkpoint->>'multimedia_executor' = 'rust' AND NOT g.authorization_settled
  AND g.status IN ('queued','running','waiting','cancelling','unknown','success','error','cancelled')
  AND (NOT $1 OR (
      g.work_id IS NULL AND g.input->>'runtime'='internal' AND g.input->>'destination'='file://'
      AND COALESCE(g.input->'frames','[]'::jsonb) IN ('null'::jsonb,'[]'::jsonb)
      AND EXISTS (
          SELECT FROM public.service_action_authorizations p
          WHERE p.id = CASE WHEN pg_input_is_valid(g.dispatch->>'authorization_permit','uuid')
                    THEN (g.dispatch->>'authorization_permit')::uuid END
            AND p.agent_id=g.agent_id AND p.runtime='internal' AND p.source='mcp'
            AND p.capability_kind='tool' AND p.capability_name=(g.input->'request'->>'operation')
            AND p.runtime_grant_id IS NULL AND p.runtime_grant_ref IS NULL
            AND p.context_key ~ '^principal:[1-9][0-9]{0,9}$'
            AND pg_input_is_valid(split_part(p.context_key,':',2),'integer')
      )
  ))
