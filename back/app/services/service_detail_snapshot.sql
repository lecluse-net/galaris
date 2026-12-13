SELECT projection.*,
       sha256(convert_to(to_jsonb(service)::text, 'UTF8'))
       || sha256(convert_to(coalesce((
            SELECT string_agg(encode(sha256(convert_to(to_jsonb(c)::text, 'UTF8')), 'hex'), '' ORDER BY c.id)
            FROM public.connections c WHERE c.service_id = service.id
       ), ''), 'UTF8'))
       || sha256(convert_to(coalesce((
            SELECT string_agg(encode(sha256(convert_to(to_jsonb(p)::text, 'UTF8')), 'hex'), '' ORDER BY p.id)
            FROM public.connection_params p JOIN public.connections c ON c.id=p.connection_id
            WHERE c.service_id = service.id
       ), ''), 'UTF8'))
       || sha256(convert_to(coalesce((
            SELECT string_agg(encode(sha256(convert_to(to_jsonb(f)::text, 'UTF8')), 'hex'), '' ORDER BY f.id)
            FROM public.connection_function_state f JOIN public.connections c ON c.id=f.connection_id
            WHERE c.service_id = service.id
       ), ''), 'UTF8'))
       || sha256(convert_to(coalesce((
            SELECT string_agg(encode(sha256(convert_to(to_jsonb(f)::text, 'UTF8')), 'hex'), '' ORDER BY f.id)
            FROM public.service_function_state f WHERE f.service_id = service.id
       ), ''), 'UTF8')) AS version_input
FROM projection JOIN public.services service ON service.id=projection.id;
