WITH RECURSIVE ancestry AS (
    SELECT t.oid AS clone, t.oid AS ancestor, t.tgparentid
    FROM pg_catalog.pg_trigger t
    JOIN pg_catalog.pg_class c ON c.oid = t.tgrelid
    JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
    WHERE n.nspname::text = ANY($1) AND c.relispartition AND t.tgparentid <> 0
      AND NOT t.tgisinternal AND (t.tgtype & 1) <> 0
    UNION ALL
    SELECT a.clone, p.oid, p.tgparentid
    FROM ancestry a JOIN pg_catalog.pg_trigger p ON p.oid = a.tgparentid
)
SELECT jsonb_build_object(
    'root', jsonb_build_object('schema', rn.nspname, 'table', r.relname, 'name', rt.tgname),
    'trigger', jsonb_build_object('schema', cn.nspname, 'table', c.relname, 'name', t.tgname),
    'mode', t.tgenabled::text,
    'comment', obj_description(t.oid, 'pg_trigger')
)
FROM ancestry a
JOIN pg_catalog.pg_trigger t ON t.oid = a.clone
JOIN pg_catalog.pg_class c ON c.oid = t.tgrelid
JOIN pg_catalog.pg_namespace cn ON cn.oid = c.relnamespace
JOIN pg_catalog.pg_trigger rt ON rt.oid = a.ancestor
JOIN pg_catalog.pg_class r ON r.oid = rt.tgrelid
JOIN pg_catalog.pg_namespace rn ON rn.oid = r.relnamespace
WHERE a.tgparentid = 0 AND rn.nspname::text = ANY($1)
  AND r.relkind = 'p' AND NOT rt.tgisinternal AND (rt.tgtype & 1) <> 0
ORDER BY cn.nspname, c.relname, t.tgname
