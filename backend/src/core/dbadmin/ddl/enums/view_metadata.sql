WITH target AS (
    SELECT c.oid, format('%I.%I', n.nspname, c.relname) AS name,
           CASE c.relkind WHEN 'm' THEN 'MATERIALIZED VIEW' ELSE 'VIEW' END AS kind
    FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
    WHERE c.oid::bigint = $1
), statements AS (
    SELECT 0 AS step, '' AS name, format('COMMENT ON %s %s IS %L', v.kind, v.name, d.description) AS sql
    FROM target v JOIN pg_description d ON d.classoid = 'pg_class'::regclass AND d.objoid = v.oid
    WHERE d.objsubid = 0
    UNION ALL
    SELECT 1, a.attname, format('COMMENT ON COLUMN %s.%I IS %L', v.name, a.attname, d.description)
    FROM target v JOIN pg_description d ON d.classoid = 'pg_class'::regclass AND d.objoid = v.oid
    JOIN pg_attribute a ON a.attrelid = v.oid AND a.attnum = d.objsubid
    UNION ALL
    SELECT 2, t.tgname, pg_get_triggerdef(t.oid, false)
    FROM target v JOIN pg_trigger t ON t.tgrelid = v.oid
    UNION ALL
    SELECT 3, t.tgname, format('COMMENT ON TRIGGER %I ON %s IS %L', t.tgname, v.name, d.description)
    FROM target v JOIN pg_trigger t ON t.tgrelid = v.oid
    JOIN pg_description d ON d.classoid = 'pg_trigger'::regclass AND d.objoid = t.oid AND d.objsubid = 0
    UNION ALL
    SELECT 4, r.rulename, pg_get_ruledef(r.oid, false)
    FROM target v JOIN pg_rewrite r ON r.ev_class = v.oid WHERE r.rulename <> '_RETURN'
    UNION ALL
    SELECT 5, r.rulename, format('COMMENT ON RULE %I ON %s IS %L', r.rulename, v.name, d.description)
    FROM target v JOIN pg_rewrite r ON r.ev_class = v.oid
    JOIN pg_description d ON d.classoid = 'pg_rewrite'::regclass AND d.objoid = r.oid AND d.objsubid = 0
    UNION ALL
    SELECT 6, s.provider, format('SECURITY LABEL FOR %I ON %s %s IS %L', s.provider, v.kind, v.name, s.label)
    FROM target v JOIN pg_seclabel s ON s.classoid = 'pg_class'::regclass AND s.objoid = v.oid
    WHERE s.objsubid = 0
    UNION ALL
    SELECT 7, s.provider, format('SECURITY LABEL FOR %I ON COLUMN %s.%I IS %L', s.provider, v.name, a.attname, s.label)
    FROM target v JOIN pg_seclabel s ON s.classoid = 'pg_class'::regclass AND s.objoid = v.oid
    JOIN pg_attribute a ON a.attrelid = v.oid AND a.attnum = s.objsubid
    UNION ALL
    SELECT 8, e.extname, format('ALTER MATERIALIZED VIEW %s DEPENDS ON EXTENSION %I', v.name, e.extname)
    FROM target v JOIN pg_depend d ON d.classid = 'pg_class'::regclass AND d.objid = v.oid
    JOIN pg_extension e ON d.refclassid = 'pg_extension'::regclass AND e.oid = d.refobjid
    WHERE v.kind = 'MATERIALIZED VIEW' AND d.deptype = 'x'
)
SELECT sql FROM statements ORDER BY step, name, sql
