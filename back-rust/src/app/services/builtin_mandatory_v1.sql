MERGE INTO public.services AS service
USING (
    SELECT declaration.code, $2::text AS label, $3::text AS description,
        CASE WHEN previous.id IS NULL THEN $4::jsonb
            WHEN jsonb_typeof(previous.connection_schema) = 'object'
                AND (previous.connection_schema->'params' IS NULL
                    OR jsonb_typeof(previous.connection_schema->'params') = 'object')
            THEN jsonb_set(previous.connection_schema, '{params}',
                ($4::jsonb->'params') || (coalesce(previous.connection_schema->'params', '{}') - 'services.work_delegation_scope'))
            ELSE previous.connection_schema
        END AS connection_schema,
        CASE WHEN $6::jsonb IS NOT NULL AND
            (previous.messenger_config IS NULL OR previous.messenger_config = 'null'::jsonb)
            THEN $6::jsonb ELSE previous.messenger_config
        END AS messenger_config
    FROM (SELECT $1::text AS code) AS declaration
    LEFT JOIN public.services AS previous USING (code)
) AS desired
ON service.code = desired.code
WHEN MATCHED AND
    (service.label, service.description, service.can_disable, service.connection_schema, service.messenger_config)
    IS DISTINCT FROM (desired.label, desired.description, false, desired.connection_schema, desired.messenger_config)
THEN UPDATE SET label = desired.label, description = desired.description, can_disable = false,
    connection_schema = desired.connection_schema, messenger_config = desired.messenger_config
WHEN NOT MATCHED THEN INSERT (code, label, description, can_disable, connection_schema, global_params, messenger_config, capabilities)
    VALUES (desired.code, desired.label, desired.description, false, desired.connection_schema, $5::jsonb, desired.messenger_config, $7::jsonb);
