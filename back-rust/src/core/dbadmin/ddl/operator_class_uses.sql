WITH relations AS (
    SELECT r.oid, r.relname
    FROM pg_class r JOIN pg_namespace n ON n.oid = r.relnamespace
    WHERE n.nspname = $1 AND r.relkind IN ('r', 'p', 'f', 'm')
), uses AS (
    SELECT r.relname, index_class.relname AS index, unnest(i.indclass) AS class
    FROM relations r JOIN pg_index i ON i.indrelid = r.oid
    JOIN pg_class index_class ON index_class.oid = i.indexrelid
    UNION
    SELECT r.relname, NULL, unnest(p.partclass)
    FROM relations r JOIN pg_partitioned_table p ON p.partrelid = r.oid
)
SELECT jsonb_build_object('relation', u.relname, 'index', u.index, 'method', m.amname,
                         'class', jsonb_build_object('schema', n.nspname, 'name', c.opcname))
FROM uses u
JOIN pg_opclass c ON c.oid = u.class
JOIN pg_namespace n ON n.oid = c.opcnamespace
JOIN pg_am m ON m.oid = c.opcmethod
WHERE c.oid >= 16384 AND left(n.nspname, 3) <> 'pg_' AND n.nspname <> 'information_schema'
  AND NOT EXISTS (SELECT FROM pg_depend d WHERE d.classid = 'pg_opclass'::regclass
                  AND d.objid = c.oid AND d.deptype = 'e')
