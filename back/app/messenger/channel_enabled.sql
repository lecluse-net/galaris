lower(coalesce(
    CASE WHEN s.global_params->'chat.channel_enabled'->>'forced'='true'
         THEN nullif(s.global_params->'chat.channel_enabled'->>'value','') END,
    nullif(setting.param_value,''),
    nullif(s.global_params->'chat.channel_enabled'->>'value',''),
    nullif(s.connection_schema->'params'->'chat.channel_enabled'->>'default',''),
    'true'
)) IN ('true','1')
