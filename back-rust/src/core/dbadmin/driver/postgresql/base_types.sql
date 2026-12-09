SELECT t.typname::text, jsonb_build_object(
    'functions', routines.functions,
    'internal_length', t.typlen,
    'passed_by_value', t.typbyval,
    'alignment', CASE t.typalign WHEN 'c' THEN 'char' WHEN 's' THEN 'int2'
                                 WHEN 'i' THEN 'int4' WHEN 'd' THEN 'double' END,
    'storage', CASE t.typstorage WHEN 'p' THEN 'plain' WHEN 'e' THEN 'external'
                                 WHEN 'x' THEN 'extended' WHEN 'm' THEN 'main' END,
    'category', t.typcategory::text,
    'preferred', t.typispreferred,
    'default', t.typdefault,
    'element', CASE WHEN elem.oid IS NOT NULL
                    THEN jsonb_build_object('schema', elem_ns.nspname, 'name', elem.typname) END,
    'delimiter', t.typdelim::text,
    'collatable', t.typcollation <> 0)
FROM pg_type t
JOIN pg_namespace n ON n.oid = t.typnamespace
LEFT JOIN pg_type elem ON elem.oid = t.typelem
LEFT JOIN pg_namespace elem_ns ON elem_ns.oid = elem.typnamespace
JOIN LATERAL (
    SELECT jsonb_object_agg(role, jsonb_build_object(
        'schema', pn.nspname, 'name', p.proname, 'arguments', coalesce(signature.arguments, '')))
        AS functions
    FROM (VALUES ('input', t.typinput), ('output', t.typoutput),
                 ('receive', t.typreceive), ('send', t.typsend),
                 ('typmod-in', t.typmodin), ('typmod-out', t.typmodout),
                 ('analyze', t.typanalyze), ('subscript', t.typsubscript)) AS refs(role, oid)
    JOIN pg_proc p ON p.oid = refs.oid
    JOIN pg_namespace pn ON pn.oid = p.pronamespace
    LEFT JOIN LATERAL (
        -- These callback signatures use built-in types and the custom type.
        -- Reproduce oidvectortypes with the callback's own schema visible.
        SELECT string_agg(CASE WHEN an.nspname = 'pg_catalog' THEN format_type(a.oid, NULL)
                               WHEN an.oid = pn.oid AND NOT EXISTS (
                                    SELECT FROM pg_type builtin
                                    WHERE builtin.typnamespace = 'pg_catalog'::regnamespace
                                      AND builtin.typname = a.typname
                               ) THEN quote_ident(a.typname)
                               ELSE format('%I.%I', an.nspname, a.typname) END,
                          ', ' ORDER BY arg.position) AS arguments
        FROM unnest(p.proargtypes) WITH ORDINALITY AS arg(oid, position)
        JOIN pg_type a ON a.oid = arg.oid
        JOIN pg_namespace an ON an.oid = a.typnamespace
    ) signature ON true
) routines ON true
WHERE n.nspname = $1 AND t.oid >= 16384 AND t.typtype = 'b' AND t.typisdefined
  AND NOT EXISTS (SELECT FROM pg_depend d WHERE d.classid = 'pg_type'::regclass
                  AND d.objid = t.oid AND d.deptype IN ('i', 'e'))
