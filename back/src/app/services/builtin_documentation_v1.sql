MERGE INTO public.services AS service
USING (VALUES
    ($1::text, 'Galaris', 'Discover and search the official Galaris documentation shipped with this installation.'),
    ($2::text, 'File sharing', 'Read an authorized packaged documentation source at galaris://documentation/.')
) AS desired(code, label, description)
ON service.code = desired.code
WHEN MATCHED AND
    (service.label, service.description, service.can_disable)
    IS DISTINCT FROM (desired.label, desired.description, false)
THEN UPDATE SET label = desired.label, description = desired.description, can_disable = false
WHEN NOT MATCHED THEN INSERT (code, label, description, can_disable, connection_schema, global_params)
    VALUES (desired.code, desired.label, desired.description, false, '{"params":{}}', '{}');
