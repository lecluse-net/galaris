EXISTS (
    SELECT FROM public.services service WHERE service.id = live.service_id AND (
        nullif(service.file_share_config->>'service', '') IS NOT NULL
        OR nullif(service.messenger_config->>'service', '') IS NOT NULL
        OR jsonb_typeof(service.mail_config) = 'object'
        -- Mail also has a Service-code transport registered directly.
        OR service.code = 'mail'
    )
)
