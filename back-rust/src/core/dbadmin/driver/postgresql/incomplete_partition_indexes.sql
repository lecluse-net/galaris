WITH RECURSIVE incomplete(index_id) AS (
    SELECT i.indexrelid
    FROM pg_index i JOIN pg_class c ON c.oid = i.indexrelid
    WHERE c.relkind = 'I' AND NOT i.indisvalid AND i.indislive
    UNION
    SELECT link.inhrelid FROM incomplete parent
    JOIN pg_inherits link ON link.inhparent = parent.index_id
)
SELECT idx.relname::text AS name, t.relname::text AS table_name,
       pg_get_indexdef(idx.oid) AS definition,
       idx.relkind = 'I' AS partitioned, i.indisvalid AS valid,
       pn.nspname::text AS parent_schema, p.relname::text AS parent_name,
       backing.contype::text AS backing_constraint
FROM incomplete src
JOIN pg_index i ON i.indexrelid = src.index_id AND i.indislive
JOIN pg_class idx ON idx.oid = i.indexrelid
JOIN pg_class t ON t.oid = i.indrelid
JOIN pg_namespace n ON n.oid = t.relnamespace
LEFT JOIN pg_inherits link ON link.inhrelid = idx.oid
LEFT JOIN pg_class p ON p.oid = link.inhparent
LEFT JOIN pg_namespace pn ON pn.oid = p.relnamespace
LEFT JOIN pg_constraint backing ON backing.conindid = idx.oid
    AND backing.conrelid = t.oid AND backing.contype IN ('p', 'u', 'x')
WHERE n.nspname = $1
  AND NOT EXISTS (SELECT FROM pg_depend d WHERE d.classid = 'pg_class'::regclass
                  AND d.objid IN (idx.oid, t.oid) AND d.deptype = 'e')
