WITH RECURSIVE enum_type AS (
    SELECT t.oid, t.typarray FROM unnest($1::text[], $2::text[]) AS target(schema, name)
    JOIN pg_namespace n ON n.nspname = target.schema
    JOIN pg_type t ON t.typnamespace = n.oid AND t.typname = target.name AND t.typtype = 'e'
), views AS (
    SELECT c.oid, c.relkind, c.reltype, t.typarray
    FROM pg_class c JOIN pg_type t ON t.oid = c.reltype
    WHERE c.relkind IN ('v', 'm')
), edges AS (
    SELECT DISTINCT w.ev_class AS dependent, source.oid AS prerequisite
    FROM pg_depend d JOIN pg_rewrite w ON w.oid = d.objid AND w.rulename = '_RETURN'
    JOIN views dependent ON dependent.oid = w.ev_class
    JOIN views source ON
        (d.refclassid = 'pg_class'::regclass AND source.oid = d.refobjid)
        OR (d.refclassid = 'pg_type'::regclass AND d.refobjid IN (source.reltype, source.typarray))
    WHERE d.classid = 'pg_rewrite'::regclass AND d.deptype = 'n' AND dependent.oid <> source.oid
), rules AS (
    SELECT d.objid FROM enum_type t JOIN pg_depend d
        ON d.refclassid = 'pg_type'::regclass AND d.refobjid IN (t.oid, t.typarray)
    WHERE d.classid = 'pg_rewrite'::regclass
    UNION
    SELECT d.objid FROM enum_type t
    JOIN pg_attribute a ON a.atttypid IN (t.oid, t.typarray) AND a.attnum > 0 AND NOT a.attisdropped
    JOIN pg_depend d ON d.refclassid = 'pg_class'::regclass
        AND d.refobjid = a.attrelid AND d.refobjsubid = a.attnum
    WHERE d.classid = 'pg_rewrite'::regclass
), direct AS (
    SELECT v.oid FROM rules JOIN pg_rewrite w ON w.oid = rules.objid
    JOIN views v ON v.oid = w.ev_class
    WHERE w.rulename = '_RETURN'
), rebuild_edges AS (
    -- Materialized views cannot detach their query with CREATE OR REPLACE.
    SELECT e.dependent, e.prerequisite FROM edges e
    JOIN views dependent ON dependent.oid = e.dependent AND dependent.relkind = 'm'
    UNION
    -- Recreating a view also changes its composite type and array type.
    SELECT dependent.oid, source.oid FROM views source
    JOIN pg_attribute a ON a.atttypid IN (source.reltype, source.typarray)
    JOIN views dependent ON dependent.oid = a.attrelid
    WHERE a.attnum > 0 AND NOT a.attisdropped
), rebuild_roots AS (
    SELECT v.oid FROM direct d JOIN views v USING (oid) WHERE v.relkind = 'm'
    UNION
    SELECT v.oid FROM enum_type t JOIN pg_attribute a ON a.atttypid IN (t.oid, t.typarray)
    JOIN views v ON v.oid = a.attrelid
    WHERE a.attnum > 0 AND NOT a.attisdropped
), rebuild(oid) AS (
    SELECT oid FROM rebuild_roots
    UNION
    SELECT e.dependent FROM rebuild r JOIN rebuild_edges e ON e.prerequisite = r.oid
), affected AS (
    SELECT oid FROM direct
    UNION
    SELECT oid FROM rebuild
    UNION
    SELECT e.dependent FROM edges e JOIN rebuild r ON r.oid = e.prerequisite
), upstream(view_oid, dependency) AS (
    SELECT oid, oid FROM affected
    UNION
    SELECT u.view_oid, e.prerequisite FROM upstream u
    JOIN edges e ON e.dependent = u.dependency
)
SELECT c.oid::bigint, n.nspname::text AS schema, c.relname::text AS name,
       pg_get_userbyid(c.relowner)::text AS owner,
       pg_get_viewdef(c.oid, false) AS definition,
       {fingerprint} AS fingerprint,
       ARRAY(SELECT unnest(c.reloptions) ORDER BY 1) AS options,
       (SELECT string_agg(options.sql, ', ' ORDER BY options.sql) FROM (
            SELECT format('%I = %L', opt.option_name, opt.option_value) AS sql
            FROM pg_options_to_table(c.reloptions) opt
            UNION ALL
            SELECT format('toast.%I = %L', opt.option_name, opt.option_value)
            FROM pg_class toast CROSS JOIN LATERAL pg_options_to_table(toast.reloptions) opt
            WHERE toast.oid = c.reltoastrelid
        ) options) AS option_sql,
       coalesce((SELECT string_agg(
           format('NULL::%s%s AS %I',
                  format_type(a.atttypid, a.atttypmod),
                  CASE WHEN col.oid IS NOT NULL
                       THEN format(' COLLATE %I.%I', col_ns.nspname, col.collname)
                       ELSE '' END,
                  a.attname), ', ' ORDER BY a.attnum)
           FROM pg_attribute a
           LEFT JOIN pg_collation col ON col.oid = a.attcollation
           LEFT JOIN pg_namespace col_ns ON col_ns.oid = col.collnamespace
           WHERE a.attrelid = c.oid AND a.attnum > 0 AND NOT a.attisdropped), '') AS placeholder_columns,
       c.relpersistence = 't' AS unsupported,
       EXISTS (SELECT FROM rebuild WHERE oid = c.oid) AS rebuild,
       c.relkind = 'm' AS materialized,
       c.relkind = 'm' AND c.relispopulated AS refresh,
       am.amname::text AS access_method, ts.spcname::text AS tablespace,
       ARRAY(SELECT u.dependency::bigint FROM upstream u
             JOIN affected parent ON parent.oid = u.dependency
             WHERE u.view_oid = c.oid AND u.dependency <> c.oid) AS prerequisites
FROM affected JOIN pg_class c USING (oid)
JOIN pg_namespace n ON n.oid = c.relnamespace
LEFT JOIN pg_am am ON am.oid = c.relam
LEFT JOIN pg_tablespace ts ON ts.oid = c.reltablespace
ORDER BY n.nspname, c.relname
