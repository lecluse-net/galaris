             WHEN 'nextcloud_talk' THEN rtrim(btrim(s.messenger_config #>> '{settings,base_url}'),'/') <> ''
                  AND jsonb_typeof(s.messenger_config #> '{settings,base_url}')='string'
                  AND nullif(s.messenger_config #>> '{param_map,login}','') IS NOT NULL
                  AND nullif(s.messenger_config #>> '{param_map,password}','') IS NOT NULL
                  AND s.connection_schema->'params'->(s.messenger_config #>> '{param_map,password}')
                      ->>'type'='password'
