WITH namespace AS (SELECT oid FROM pg_namespace WHERE nspname = $1)
SELECT 'parser' AS kind, p.prsname::text AS name, '(' || functions.options || ')' AS definition,
       NULL::text AS owner, obj_description(p.oid, 'pg_ts_parser') AS comment,
       NULL::text AS dictionary_options, NULL::jsonb AS mappings
FROM pg_ts_parser p JOIN namespace n ON n.oid = p.prsnamespace
CROSS JOIN LATERAL (
    SELECT string_agg(format('%s = %I.%I', entry.property, fn_ns.nspname, fn.proname),
                      ', ' ORDER BY entry.position) AS options
    FROM (VALUES (1, 'START', p.prsstart), (2, 'GETTOKEN', p.prstoken),
                 (3, 'END', p.prsend), (4, 'LEXTYPES', p.prslextype),
                 (5, 'HEADLINE', p.prsheadline)) AS entry(position, property, function_oid)
    JOIN pg_proc fn ON fn.oid = entry.function_oid
    JOIN pg_namespace fn_ns ON fn_ns.oid = fn.pronamespace
) functions
WHERE NOT EXISTS (SELECT FROM pg_depend d WHERE d.classid = 'pg_ts_parser'::regclass
                  AND d.objid = p.oid AND d.deptype = 'e')
UNION ALL
SELECT 'template', t.tmplname::text, '(' || functions.options || ')',
       NULL, obj_description(t.oid, 'pg_ts_template'), NULL, NULL
FROM pg_ts_template t JOIN namespace n ON n.oid = t.tmplnamespace
CROSS JOIN LATERAL (
    SELECT string_agg(format('%s = %I.%I', entry.property, fn_ns.nspname, fn.proname),
                      ', ' ORDER BY entry.position) AS options
    FROM (VALUES (1, 'INIT', t.tmplinit), (2, 'LEXIZE', t.tmpllexize))
        AS entry(position, property, function_oid)
    JOIN pg_proc fn ON fn.oid = entry.function_oid
    JOIN pg_namespace fn_ns ON fn_ns.oid = fn.pronamespace
) functions
WHERE NOT EXISTS (SELECT FROM pg_depend d WHERE d.classid = 'pg_ts_template'::regclass
                  AND d.objid = t.oid AND d.deptype = 'e')
UNION ALL
SELECT 'dictionary', d.dictname::text, format('(TEMPLATE = %I.%I)', tmpl_ns.nspname, t.tmplname),
       pg_get_userbyid(d.dictowner)::text, obj_description(d.oid, 'pg_ts_dict'), d.dictinitoption, NULL
FROM pg_ts_dict d JOIN namespace n ON n.oid = d.dictnamespace
JOIN pg_ts_template t ON t.oid = d.dicttemplate
JOIN pg_namespace tmpl_ns ON tmpl_ns.oid = t.tmplnamespace
WHERE NOT EXISTS (SELECT FROM pg_depend e WHERE e.classid = 'pg_ts_dict'::regclass
                  AND e.objid = d.oid AND e.deptype = 'e')
UNION ALL
SELECT 'configuration', c.cfgname::text, format('(PARSER = %I.%I)', parser_ns.nspname, p.prsname),
       pg_get_userbyid(c.cfgowner)::text, obj_description(c.oid, 'pg_ts_config'), NULL,
       coalesce((
           SELECT jsonb_object_agg(mapping.alias, mapping.dictionaries) FROM (
               SELECT token.alias, jsonb_agg(jsonb_build_array(dict_ns.nspname, d.dictname)
                                            ORDER BY m.mapseqno) AS dictionaries
               FROM pg_ts_config_map m JOIN pg_ts_dict d ON d.oid = m.mapdict
               JOIN pg_namespace dict_ns ON dict_ns.oid = d.dictnamespace
               JOIN LATERAL pg_catalog.ts_token_type(c.cfgparser) token ON token.tokid = m.maptokentype
               WHERE m.mapcfg = c.oid GROUP BY token.alias
           ) mapping
       ), '{}'::jsonb)
FROM pg_ts_config c JOIN namespace n ON n.oid = c.cfgnamespace
JOIN pg_ts_parser p ON p.oid = c.cfgparser
JOIN pg_namespace parser_ns ON parser_ns.oid = p.prsnamespace
WHERE NOT EXISTS (SELECT FROM pg_depend e WHERE e.classid = 'pg_ts_config'::regclass
                  AND e.objid = c.oid AND e.deptype = 'e')
