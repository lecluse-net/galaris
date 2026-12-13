WITH ranges AS (
    SELECT t.typname::text AS name, r.rngtypid, r.rngmultitypid, r.rngcanonical, r.rngsubdiff
    FROM pg_catalog.pg_range r
    JOIN pg_catalog.pg_type t ON t.oid = r.rngtypid
    JOIN pg_catalog.pg_namespace n ON n.oid = t.typnamespace
    WHERE n.nspname = $1 AND NOT EXISTS (
        SELECT FROM pg_catalog.pg_depend d WHERE d.classid = 'pg_catalog.pg_type'::regclass
        AND d.objid = t.oid AND d.deptype = 'e'
    )
), dependencies AS (
    SELECT r.name, f.role, f.oid
    FROM ranges r CROSS JOIN LATERAL (VALUES
        ('canonical', r.rngcanonical::oid), ('subtype-diff', r.rngsubdiff::oid)
    ) f(role, oid)
    UNION
    SELECT r.name, 'constructor', d.objid
    FROM ranges r JOIN pg_catalog.pg_depend d ON d.refobjid IN (r.rngtypid, r.rngmultitypid)
      AND d.refclassid = 'pg_catalog.pg_type'::regclass
      AND d.classid = 'pg_catalog.pg_proc'::regclass AND d.deptype = 'i'
)
SELECT d.name AS range_name, d.role, n.nspname::text AS routine_schema,
       p.proname::text AS routine_name, p.oid::bigint AS routine_oid
FROM dependencies d
JOIN pg_catalog.pg_proc p ON p.oid = d.oid
JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace
