WITH RECURSIVE targets AS (
    SELECT t.oid, t.typarray
    FROM unnest($1::text[], $2::text[]) x(schema, name)
    JOIN pg_namespace n ON n.nspname = x.schema
    JOIN pg_type t ON t.typnamespace = n.oid AND t.typname = x.name
),
rebuilt AS (SELECT unnest($3::bigint[])::oid AS oid),
related AS (
    SELECT c.oid, c.conparentid FROM pg_constraint c
    WHERE c.contype = 'f'
      AND (c.conrelid IN (SELECT oid FROM rebuilt) OR c.confrelid IN (SELECT oid FROM rebuilt))
    UNION
    SELECT parent.oid, parent.conparentid FROM related child
    JOIN pg_constraint parent ON parent.oid = child.conparentid
)
SELECT c.oid::bigint, n.nspname::text AS schema, r.relname::text AS table,
       c.conname::text AS name, rn.nspname::text AS referenced_schema,
       rr.relname::text AS referenced_table, pg_get_constraintdef(c.oid, false) AS definition,
       EXISTS (SELECT FROM related k WHERE k.oid = c.oid) AS touches_rebuild,
       (NOT c.convalidated AND rr.relispartition AND rr.oid IN (SELECT oid FROM rebuilt))
           AS unvalidated_rebuilt_branch
FROM pg_constraint c
JOIN pg_class r ON r.oid = c.conrelid
JOIN pg_namespace n ON n.oid = r.relnamespace
JOIN pg_class rr ON rr.oid = c.confrelid
JOIN pg_namespace rn ON rn.oid = rr.relnamespace
WHERE c.contype = 'f' AND c.conparentid = 0 AND (
    EXISTS (SELECT FROM related k WHERE k.oid = c.oid)
    OR EXISTS (
        SELECT FROM targets t JOIN pg_attribute a ON a.atttypid IN (t.oid, t.typarray)
        WHERE (a.attrelid = c.conrelid AND a.attnum = ANY(c.conkey))
           OR (a.attrelid = c.confrelid AND a.attnum = ANY(c.confkey))
    )
)
ORDER BY c.oid
