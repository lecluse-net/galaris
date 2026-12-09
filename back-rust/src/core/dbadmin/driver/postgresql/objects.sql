-- Read object definitions through PostgreSQL's own deparsers.
WITH namespace AS (SELECT oid FROM pg_namespace WHERE nspname = $1),
extension_relations AS (
    SELECT d.objid FROM pg_depend d JOIN pg_class c ON c.oid = d.objid
    JOIN namespace n ON n.oid = c.relnamespace
    WHERE d.classid = 'pg_class'::regclass AND d.deptype = 'e'
)
SELECT c.relname::text AS name, c.relkind::text AS kind, NULL::text AS parent,
       NULL::text AS identity_arguments,
       CASE WHEN c.relkind = 'S' THEN
           format('AS %s INCREMENT BY %s MINVALUE %s MAXVALUE %s START WITH %s CACHE %s %s',
                  format_type(s.seqtypid, NULL), s.seqincrement, s.seqmin, s.seqmax,
                  s.seqstart, s.seqcache, CASE WHEN s.seqcycle THEN 'CYCLE' ELSE 'NO CYCLE' END)
       ELSE pg_get_viewdef(c.oid) END AS definition,
       owner.relname::text AS owner_table, a.attname::text AS owner_column,
       NULL::text AS trigger_mode
FROM pg_class c JOIN namespace n ON n.oid = c.relnamespace
LEFT JOIN pg_sequence s ON s.seqrelid = c.oid
LEFT JOIN pg_depend d ON d.classid = 'pg_class'::regclass AND d.objid = c.oid AND d.deptype = 'a'
    AND d.refclassid = 'pg_class'::regclass AND d.refobjsubid > 0 AND c.relkind = 'S'
LEFT JOIN pg_class owner ON owner.oid = d.refobjid
LEFT JOIN pg_attribute a ON a.attrelid = d.refobjid AND a.attnum = d.refobjsubid
WHERE c.relkind IN ('v', 'm', 'S')
AND NOT EXISTS (SELECT FROM pg_depend e WHERE e.classid = 'pg_class'::regclass AND e.objid = c.oid
                 AND (e.deptype = 'e' OR (c.relkind = 'S' AND e.deptype = 'i')))
UNION ALL
SELECT con.conname::text, con.contype::text, c.relname::text, NULL,
       pg_get_constraintdef(con.oid, con.contype = 'c'), NULL, NULL, NULL
FROM pg_constraint con JOIN pg_class c ON c.oid = con.conrelid
JOIN namespace n ON n.oid = c.relnamespace
WHERE con.contype IN ('p', 'f', 'u', 'c', 'x') AND con.conparentid = 0 AND con.conislocal
AND NOT EXISTS (SELECT FROM extension_relations e WHERE e.objid = c.oid)
UNION ALL
SELECT p.proname::text, CASE WHEN p.prokind = 'p' THEN 'P' ELSE 'F' END, NULL, oidvectortypes(p.proargtypes),
       pg_get_functiondef(p.oid), NULL, NULL, NULL
FROM pg_proc p JOIN namespace n ON n.oid = p.pronamespace
WHERE p.prokind IN ('f', 'p', 'w')
AND NOT EXISTS (SELECT FROM pg_depend d WHERE d.classid = 'pg_proc'::regclass
                AND d.objid = p.oid AND d.deptype = 'e')
UNION ALL
SELECT idx.relname::text, 'i', c.relname::text, NULL,
       CASE WHEN starts_with(pg_get_indexdef(idx.oid), prefix.qualified)
            THEN prefix.local || substr(pg_get_indexdef(idx.oid), length(prefix.qualified) + 1)
            WHEN idx.relkind = 'I' AND starts_with(pg_get_indexdef(idx.oid), prefix.only_qualified)
            THEN prefix.local || substr(pg_get_indexdef(idx.oid), length(prefix.only_qualified) + 1)
            ELSE pg_get_indexdef(idx.oid) END, NULL, NULL, NULL
FROM pg_index i JOIN pg_class idx ON idx.oid = i.indexrelid
JOIN pg_class c ON c.oid = i.indrelid JOIN namespace n ON n.oid = c.relnamespace
CROSS JOIN LATERAL (
    SELECT format('CREATE %sINDEX %I ON %I.%I ',
                  CASE WHEN i.indisunique THEN 'UNIQUE ' ELSE '' END, idx.relname, $1, c.relname) AS qualified,
           format('CREATE %sINDEX %I ON ONLY %I.%I ',
                  CASE WHEN i.indisunique THEN 'UNIQUE ' ELSE '' END, idx.relname, $1, c.relname) AS only_qualified,
           format('CREATE %sINDEX %I ON %I ',
                  CASE WHEN i.indisunique THEN 'UNIQUE ' ELSE '' END, idx.relname, c.relname) AS local
) prefix
WHERE idx.relkind IN ('i', 'I') AND NOT idx.relispartition AND i.indisvalid
AND NOT EXISTS (SELECT FROM extension_relations e WHERE e.objid IN (idx.oid, c.oid))
AND NOT EXISTS (SELECT FROM pg_constraint k WHERE k.conindid = idx.oid AND k.contype IN ('p', 'u', 'x'))
UNION ALL
SELECT t.tgname::text, 't', c.relname::text, NULL,
       pg_get_triggerdef(t.oid), NULL, NULL, t.tgenabled::text
FROM pg_trigger t JOIN pg_class c ON c.oid = t.tgrelid
JOIN namespace n ON n.oid = c.relnamespace
WHERE NOT t.tgisinternal AND t.tgparentid = 0
AND NOT EXISTS (SELECT FROM extension_relations e WHERE e.objid = c.oid)
UNION ALL
SELECT pol.polname::text, 'L', c.relname::text, NULL,
       format('AS %s FOR %s TO %s',
            CASE WHEN pol.polpermissive THEN 'PERMISSIVE' ELSE 'RESTRICTIVE' END,
            CASE pol.polcmd WHEN '*' THEN 'ALL' WHEN 'r' THEN 'SELECT'
                WHEN 'a' THEN 'INSERT' WHEN 'w' THEN 'UPDATE' WHEN 'd' THEN 'DELETE' END,
            (SELECT string_agg(CASE WHEN role = 0 THEN 'PUBLIC'
                                    ELSE quote_ident(pg_get_userbyid(role)) END, ', ' ORDER BY
                CASE WHEN role = 0 THEN 'PUBLIC' ELSE quote_ident(pg_get_userbyid(role)) END)
             FROM unnest(pol.polroles) role))
       || coalesce(' USING (' || pg_get_expr(pol.polqual, pol.polrelid) || ')', '')
       || coalesce(' WITH CHECK (' || pg_get_expr(pol.polwithcheck, pol.polrelid) || ')', ''),
       NULL, NULL, NULL
FROM pg_policy pol JOIN pg_class c ON c.oid = pol.polrelid
JOIN namespace n ON n.oid = c.relnamespace
WHERE NOT EXISTS (SELECT FROM extension_relations e WHERE e.objid = c.oid)
UNION ALL
SELECT r.rulename::text, 'W', c.relname::text, NULL,
       pg_get_ruledef(r.oid), NULL, NULL, NULL
FROM pg_rewrite r JOIN pg_class c ON c.oid = r.ev_class
JOIN namespace n ON n.oid = c.relnamespace
WHERE r.rulename <> '_RETURN'
  AND NOT EXISTS (SELECT FROM extension_relations e WHERE e.objid = c.oid)
