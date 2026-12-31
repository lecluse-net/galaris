SELECT c.id, s.id, s.messenger_config->>'service',
            CASE WHEN s.messenger_config->>'service'='one_bot' THEN s.messenger_config#>>'{settings,platform}'
                 ELSE s.messenger_config#>>'{settings,base_url}' END,
            CASE WHEN s.messenger_config->>'service'='one_bot' THEN listener.protocol_cursors->>'one_bot_archive'
                 ELSE /* account cursor */ END
         FROM public.connections c JOIN public.services s ON s.id=c.service_id
         LEFT JOIN public.messenger_listener_state listener ON listener.connection_id=c.id
         JOIN public.params channels ON channels.name='MESSENGER_ENABLED_CHANNELS'
         WHERE c.agent_id=$1 AND c.active
           AND CASE WHEN pg_input_is_valid(channels.value, 'jsonb')
                    THEN channels.value::jsonb @> jsonb_build_array(s.messenger_config->>'service')
                    ELSE false END
           AND EXISTS(SELECT FROM public.messenger_files f
                      WHERE f.connection_id=c.id AND f.deleted_at IS NULL)
           AND CASE s.messenger_config->>'service'
             WHEN 'one_bot' THEN nullif(s.messenger_config #>> '{settings,platform}','') IS NOT NULL
                  AND jsonb_typeof(s.messenger_config #> '{settings,platform}')='string'
                  AND nullif(s.messenger_config #>> '{param_map,user_id}','') IS NOT NULL
                  AND nullif(s.messenger_config #>> '{param_map,token}','') IS NOT NULL
             /* archive account predicate */
             ELSE false END
