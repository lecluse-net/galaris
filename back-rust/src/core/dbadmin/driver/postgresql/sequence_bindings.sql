WITH RECURSIVE changed(oid) AS (
    SELECT name::regclass::oid FROM unnest($3::text[]) name
    UNION
    SELECT i.inhparent FROM pg_inherits i JOIN changed c ON c.oid = i.inhrelid
), selected AS (
    SELECT seq.oid, seq.relnamespace, seq.relname
    FROM pg_class seq JOIN pg_namespace ns ON ns.oid = seq.relnamespace
    WHERE seq.relkind = 'S' AND (ns.nspname::text = ANY($1)
        OR seq.oid IN (SELECT name::regclass::oid FROM unnest($2::text[]) name))
), owned AS (
    SELECT seq.oid AS sequence, d.refobjid AS relation, d.refobjsubid AS attribute_number
    FROM selected seq JOIN pg_depend d ON d.classid = 'pg_class'::regclass AND d.objid = seq.oid
        AND d.deptype IN ('a', 'i') AND d.refclassid = 'pg_class'::regclass AND d.refobjsubid > 0
), consumers AS (
    SELECT seq.oid AS sequence, def.adrelid AS relation, def.adnum AS attribute_number
    FROM selected seq JOIN pg_depend d ON d.refobjid = seq.oid
        AND d.classid = 'pg_attrdef'::regclass AND d.refclassid = 'pg_class'::regclass
    JOIN pg_attrdef def ON def.oid = d.objid
), bindings AS (
    SELECT * FROM owned
    UNION ALL
    -- BddAdmin also uses a conventional sequence for legacy tables without OWNED BY.
    SELECT seq.oid, tab.oid, a.attnum
    FROM selected seq JOIN pg_class tab ON tab.relnamespace = seq.relnamespace
        AND seq.relname::text = tab.relname::text || '_id_seq' AND tab.relkind IN ('r', 'p')
    JOIN pg_attribute a ON a.attrelid = tab.oid AND a.attname::text = $4 AND NOT a.attisdropped
        AND a.atttypid IN ('smallint'::regtype, 'integer'::regtype, 'bigint'::regtype)
    WHERE NOT EXISTS (SELECT FROM owned o WHERE o.sequence = seq.oid)
        AND NOT EXISTS (
            SELECT FROM consumers u WHERE u.sequence = seq.oid
                AND (u.relation, u.attribute_number) <> (tab.oid, a.attnum)
        )
)
SELECT ns.nspname::text AS schema, seq.relname::text AS name,
    nt.nspname::text AS table_schema, tab.relname::text AS table_name,
    a.attname::text AS column, s.seqincrement AS increment, s.seqmin AS minimum, s.seqmax AS maximum,
    EXISTS (SELECT FROM consumers u WHERE u.sequence = seq.oid
        AND (u.relation, u.attribute_number) <> (tab.oid, a.attnum)) AS shared
FROM selected seq JOIN pg_sequence s ON s.seqrelid = seq.oid
JOIN pg_namespace ns ON ns.oid = seq.relnamespace
JOIN bindings b ON b.sequence = seq.oid
JOIN pg_class tab ON tab.oid = b.relation JOIN pg_namespace nt ON nt.oid = tab.relnamespace
JOIN pg_attribute a ON a.attrelid = b.relation AND a.attnum = b.attribute_number
WHERE ns.nspname::text = ANY($1) OR tab.oid IN (SELECT oid FROM changed)
ORDER BY table_schema, table_name, schema, name
