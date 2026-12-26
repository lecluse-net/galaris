WITH RECURSIVE wanted AS (
    SELECT w.kind, w.relation, w.name, c.oid AS relation_id
    FROM pg_catalog.jsonb_to_recordset($1::jsonb) AS w(kind text, relation text, name text)
    LEFT JOIN pg_catalog.pg_class c ON c.relnamespace = 'public'::regnamespace
        AND c.relname = w.relation AND c.relkind IN ('r', 'p', 'f')
), roots AS (
    SELECT w.*, 'pg_catalog.pg_class'::regclass::oid AS classid, relation_id AS objid, 0 AS subid
    FROM wanted w WHERE kind = 'table' AND relation_id IS NOT NULL
    UNION ALL
    SELECT w.*, 'pg_catalog.pg_class'::regclass, a.attrelid, a.attnum::integer
    FROM wanted w JOIN pg_catalog.pg_attribute a ON a.attrelid = w.relation_id AND a.attname = w.name
    WHERE w.kind = 'column' AND a.attnum > 0 AND NOT a.attisdropped
    UNION ALL
    SELECT w.*, 'pg_catalog.pg_constraint'::regclass, c.oid, 0
    FROM wanted w JOIN pg_catalog.pg_constraint c ON c.conrelid = w.relation_id AND c.conname = w.name
    WHERE c.contype::text = w.kind
    UNION ALL
    SELECT w.*, 'pg_catalog.pg_class'::regclass, i.indexrelid, 0
    FROM wanted w JOIN pg_catalog.pg_index i ON i.indrelid = w.relation_id
    JOIN pg_catalog.pg_class idx ON idx.oid = i.indexrelid AND idx.relname = w.name
    WHERE w.kind = 'index' AND idx.relnamespace = 'public'::regnamespace
    UNION ALL
    SELECT w.*, 'pg_catalog.pg_class'::regclass, seq.oid, 0
    FROM wanted w JOIN pg_catalog.pg_depend d ON d.refclassid = 'pg_catalog.pg_class'::regclass
        AND d.refobjid = w.relation_id AND d.refobjsubid > 0 AND d.deptype IN ('a', 'i')
        AND d.classid = 'pg_catalog.pg_class'::regclass
    JOIN pg_catalog.pg_class seq ON seq.oid = d.objid AND seq.relkind = 'S' AND seq.relname = w.name
    WHERE w.kind = 'sequence' AND seq.relnamespace = 'public'::regnamespace
    UNION ALL
    SELECT w.*, 'pg_catalog.pg_trigger'::regclass, t.oid, 0
    FROM wanted w JOIN pg_catalog.pg_trigger t ON t.tgrelid = w.relation_id AND t.tgname = w.name
    WHERE w.kind = 'trigger' AND NOT t.tgisinternal
    UNION ALL
    SELECT w.*, 'pg_catalog.pg_policy'::regclass, p.oid, 0
    FROM wanted w JOIN pg_catalog.pg_policy p ON p.polrelid = w.relation_id AND p.polname = w.name
    WHERE w.kind = 'policy'
    UNION ALL
    SELECT w.*, 'pg_catalog.pg_rewrite'::regclass, r.oid, 0
    FROM wanted w JOIN pg_catalog.pg_rewrite r ON r.ev_class = w.relation_id AND r.rulename = w.name
    WHERE w.kind = 'rule'
    UNION ALL
    SELECT w.*, 'pg_catalog.pg_statistic_ext'::regclass, s.oid, 0
    FROM wanted w JOIN pg_catalog.pg_statistic_ext s ON s.stxrelid = w.relation_id AND s.stxname = w.name
    WHERE w.kind = 'statistics' AND s.stxnamespace = 'public'::regnamespace
), implicit(classid, objid, subid) AS (
    SELECT classid, objid, subid FROM roots
    UNION
    SELECT d.classid, d.objid, d.objsubid
    FROM implicit i JOIN pg_catalog.pg_depend d
      ON d.refclassid = i.classid AND d.refobjid = i.objid AND (i.subid = 0 OR i.subid = d.refobjsubid)
    WHERE d.deptype IN ('a', 'i', 'P', 'S', 'x')
), relation_parts AS (
    SELECT c.oid, c.reltype, c.reltoastrelid, t.typarray
    FROM roots r JOIN pg_catalog.pg_class c ON c.oid = r.objid
    LEFT JOIN pg_catalog.pg_type t ON t.oid = c.reltype
    WHERE r.kind = 'table'
), intrinsic(classid, objid) AS (
    SELECT 'pg_catalog.pg_type'::regclass::oid, reltype FROM relation_parts
    UNION SELECT 'pg_catalog.pg_type'::regclass, typarray FROM relation_parts
    UNION SELECT 'pg_catalog.pg_class'::regclass, reltoastrelid FROM relation_parts
    UNION SELECT 'pg_catalog.pg_class'::regclass, i.indexrelid FROM relation_parts r
      JOIN pg_catalog.pg_index i ON i.indrelid = r.reltoastrelid
    UNION SELECT 'pg_catalog.pg_attrdef'::regclass, a.oid FROM roots r
      JOIN pg_catalog.pg_attrdef a ON a.adrelid = r.relation_id AND (r.subid = 0 OR a.adnum = r.subid)
      WHERE r.kind IN ('table', 'column')
    -- PostgreSQL 18+ exposes column nullability as an automatic dependency.
    UNION SELECT 'pg_catalog.pg_constraint'::regclass, c.oid FROM roots r
      JOIN pg_catalog.pg_constraint c ON c.conrelid = r.relation_id AND c.contype = 'n'
        AND (r.subid = 0 OR c.conkey = ARRAY[r.subid::smallint])
      WHERE r.kind IN ('table', 'column')
    UNION SELECT 'pg_catalog.pg_class'::regclass, seq.seqrelid FROM roots r
      JOIN pg_catalog.pg_depend d ON d.refclassid = 'pg_catalog.pg_class'::regclass
        AND d.refobjid = r.relation_id AND d.refobjsubid > 0 AND (r.subid = 0 OR r.subid = d.refobjsubid)
        AND d.deptype = 'i' AND d.classid = 'pg_catalog.pg_class'::regclass
      JOIN pg_catalog.pg_sequence seq ON seq.seqrelid = d.objid WHERE r.kind IN ('table', 'column')
    UNION SELECT 'pg_catalog.pg_class'::regclass, c.conindid FROM roots r
      JOIN pg_catalog.pg_constraint c ON r.classid = 'pg_catalog.pg_constraint'::regclass AND c.oid = r.objid
      WHERE c.contype IN ('p', 'u', 'x') AND c.conindid <> 0
    UNION SELECT 'pg_catalog.pg_trigger'::regclass, t.oid FROM roots r
      JOIN pg_catalog.pg_trigger t ON r.classid = 'pg_catalog.pg_constraint'::regclass AND t.tgconstraint = r.objid
      WHERE t.tgisinternal
)
SELECT description FROM (
    SELECT pg_catalog.format('unresolved contraction %s public.%I.%I', w.kind, w.relation, w.name) AS description
    FROM wanted w WHERE (SELECT count(*) FROM roots r WHERE (r.kind, r.relation, r.name) = (w.kind, w.relation, w.name)) <> 1
    UNION ALL
    SELECT pg_catalog.pg_describe_object(i.classid, i.objid, i.subid)
    FROM implicit i
    WHERE NOT EXISTS (SELECT FROM roots r WHERE r.classid = i.classid AND r.objid = i.objid
                      AND (r.subid = 0 OR r.subid = i.subid))
      AND NOT EXISTS (SELECT FROM intrinsic r WHERE r.classid = i.classid AND r.objid = i.objid)
    UNION ALL
    -- A local view must keep working. Retain the source rather than trying
    -- DROP, which would abort the rest of the synchronization with 2BP01.
    SELECT DISTINCT pg_catalog.format('dependent view %s', rewrite.ev_class::regclass)
    FROM roots r JOIN pg_catalog.pg_depend d
      ON d.refclassid = r.classid AND d.refobjid = r.objid
        AND (r.subid = 0 OR r.subid = d.refobjsubid)
    JOIN pg_catalog.pg_rewrite rewrite ON d.classid = 'pg_catalog.pg_rewrite'::regclass
        AND rewrite.oid = d.objid AND rewrite.rulename = '_RETURN'
    WHERE d.deptype = 'n'
    UNION ALL
    SELECT pg_catalog.format('child relation %s', i.inhrelid::regclass)
    FROM roots r JOIN pg_catalog.pg_inherits i ON i.inhparent = r.relation_id
    WHERE r.kind = 'column' OR (r.kind = 'table' AND NOT EXISTS (
        SELECT FROM roots child WHERE child.kind = 'table' AND child.objid = i.inhrelid
    ))
) blockers ORDER BY description LIMIT 10
