WITH target AS (
    SELECT c.oid, format('%I.%I', n.nspname, c.relname) AS name
    FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
    WHERE c.oid::bigint = $1
), indexes AS (
    SELECT idx.oid, idx.relname, v.name AS view_name, i.indisclustered,
           format('%I.%I', n.nspname, idx.relname) AS name
    FROM target v JOIN pg_index i ON i.indrelid = v.oid
    JOIN pg_class idx ON idx.oid = i.indexrelid
    JOIN pg_namespace n ON n.oid = idx.relnamespace
), column_options AS (
    SELECT v.name, a.attname, a.attstattarget, a.attcompression, a.attstorage, t.typstorage,
           (SELECT string_agg(format('%I = %L', option_name, option_value), ', ' ORDER BY option_name)
            FROM pg_options_to_table(a.attoptions) WHERE left(option_name, 3) <> 'pg_') AS options
    FROM target v JOIN pg_attribute a ON a.attrelid = v.oid JOIN pg_type t ON t.oid = a.atttypid
    WHERE a.attnum > 0 AND NOT a.attisdropped
), statements AS (
    SELECT 0 AS step, a.attname::text AS name,
           format('ALTER MATERIALIZED VIEW %s ALTER COLUMN %I SET STORAGE %s',
                  a.name, a.attname, CASE a.attstorage
                    WHEN 'p' THEN 'PLAIN' WHEN 'e' THEN 'EXTERNAL'
                    WHEN 'x' THEN 'EXTENDED' WHEN 'm' THEN 'MAIN' END) AS sql
    FROM column_options a WHERE a.attstorage <> a.typstorage
    UNION ALL
    SELECT 1, a.attname, format('ALTER MATERIALIZED VIEW %s ALTER COLUMN %I SET COMPRESSION %s',
                  a.name, a.attname, CASE a.attcompression WHEN 'p' THEN 'pglz' WHEN 'l' THEN 'lz4' END)
    FROM column_options a WHERE a.attcompression IN ('p', 'l')
    UNION ALL
    SELECT 2, a.attname, format('ALTER MATERIALIZED VIEW %s ALTER COLUMN %I SET STATISTICS %s',
                  a.name, a.attname, a.attstattarget)
    FROM column_options a WHERE a.attstattarget >= 0
    UNION ALL
    SELECT 3, a.attname, format('ALTER MATERIALIZED VIEW %s ALTER COLUMN %I SET (%s)',
                  a.name, a.attname, a.options)
    FROM column_options a WHERE a.options IS NOT NULL
    UNION ALL
    SELECT 4, i.name, pg_get_indexdef(i.oid) FROM indexes i
    UNION ALL
    SELECT 5, i.name, format('ALTER INDEX %s ALTER COLUMN %s SET STATISTICS %s', i.name, a.attnum, a.attstattarget)
    FROM indexes i JOIN pg_attribute a ON a.attrelid = i.oid AND a.attnum > 0
    WHERE NOT a.attisdropped AND a.attstattarget >= 0
    UNION ALL
    SELECT 6, i.name, format('COMMENT ON INDEX %s IS %L', i.name, d.description)
    FROM indexes i JOIN pg_description d ON d.classoid = 'pg_class'::regclass AND d.objoid = i.oid
    WHERE d.objsubid = 0
    UNION ALL
    SELECT 7, i.name, format('ALTER INDEX %s DEPENDS ON EXTENSION %I', i.name, e.extname)
    FROM indexes i JOIN pg_depend d ON d.classid = 'pg_class'::regclass AND d.objid = i.oid
    JOIN pg_extension e ON d.refclassid = 'pg_extension'::regclass AND e.oid = d.refobjid
    WHERE d.deptype = 'x'
    UNION ALL
    SELECT 8, i.name, format('ALTER MATERIALIZED VIEW %s CLUSTER ON %I', i.view_name, i.relname)
    FROM indexes i WHERE i.indisclustered
)
SELECT sql FROM statements ORDER BY step, name, sql
