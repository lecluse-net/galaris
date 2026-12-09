WITH targets AS (
    SELECT t.oid, t.typarray
    FROM unnest($1::text[], $2::text[]) x(schema, name)
    JOIN pg_namespace n ON n.nspname = x.schema
    JOIN pg_type t ON t.typnamespace = n.oid AND t.typname = x.name
),
roots AS (
    SELECT DISTINCT pg_partition_root(p.partrelid) AS root
    FROM pg_partitioned_table p
    JOIN pg_attribute a ON a.attrelid = p.partrelid
    JOIN targets t ON a.atttypid IN (t.oid, t.typarray)
    WHERE a.attnum > 0 AND NOT a.attisdropped AND a.attnum = ANY(p.partattrs)
)
SELECT c.oid::bigint AS oid, tree.level AS depth,
       n.nspname::text AS schema, c.relname::text AS name,
       tree.parentrelid::oid::bigint AS parent,
       coalesce(p.partstrat IN ('l', 'h', 'r') AND 0 <> ALL(p.partattrs), tree.isleaf)
           AND c.relkind IN ('r', 'p') AS supported,
       (SELECT jsonb_object_agg(a.attname, jsonb_build_array(tn.nspname, typ.typname, a.atttypid = t.typarray))
        FROM pg_attribute a JOIN targets t ON a.atttypid IN (t.oid, t.typarray)
        JOIN pg_type typ ON typ.oid = t.oid JOIN pg_namespace tn ON tn.oid = typ.typnamespace
        WHERE a.attrelid = c.oid AND a.attnum > 0 AND NOT a.attisdropped) AS enum_columns
FROM roots CROSS JOIN LATERAL pg_partition_tree(roots.root) tree
JOIN pg_class c ON c.oid = tree.relid JOIN pg_namespace n ON n.oid = c.relnamespace
LEFT JOIN pg_partitioned_table p ON p.partrelid = c.oid
ORDER BY roots.root, tree.level, n.nspname, c.relname
