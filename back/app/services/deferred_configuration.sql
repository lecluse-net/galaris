-- Identical snapshot witness for the host projection and the SQLx dispatch claim.
-- Transaction identities fence concurrent projection. This is not the durable
-- action fingerprint, and no credentials leave PostgreSQL through this query.
SELECT encode(sha256(convert_to(jsonb_build_array(
    s.xmin::text,
    c.xmin::text,
    coalesce((
        SELECT jsonb_agg(jsonb_build_array(p.id, p.xmin::text) ORDER BY p.id)
        FROM public.connection_params p WHERE p.connection_id = c.id
    ), '[]'::jsonb),
    EXISTS(SELECT 1 FROM public.connection_oauth o WHERE o.connection_id = c.id AND o.grant IS NOT NULL)
)::text, 'UTF8')), 'hex')
FROM public.connections c JOIN public.services s ON s.id = c.service_id
WHERE c.id = $1 AND s.id = $2
