WITH namespace AS (SELECT oid FROM pg_namespace WHERE nspname = $1),
user_types AS (
    SELECT t.* FROM pg_type t JOIN namespace n ON t.typnamespace = n.oid
    WHERE NOT EXISTS (SELECT FROM pg_depend d WHERE d.classid = 'pg_type'::regclass
                      AND d.objid = t.oid AND d.deptype = 'e')
)
SELECT e.extname::text AS name, 'E'::text AS kind, NULL::text AS parent,
       NULL::text AS identity_arguments, e.extversion AS definition,
       NULL::text AS owner_table, NULL::text AS owner_column, NULL::text AS trigger_mode
FROM pg_extension e JOIN namespace n ON n.oid = e.extnamespace
UNION ALL
SELECT t.typname::text, 'D', NULL, NULL,
       format_type(t.typbasetype, t.typtypmod)
       || CASE WHEN t.typcollation <> base.typcollation THEN format(' COLLATE %I.%I', cn.nspname, coll.collname) ELSE '' END
       || coalesce(' DEFAULT ' || pg_get_expr(t.typdefaultbin, 0), '')
       || CASE WHEN t.typnotnull THEN coalesce(
          (SELECT format(' CONSTRAINT %I NOT NULL', c.conname) FROM pg_constraint c
           WHERE c.contypid = t.oid AND c.contype = 'n' ORDER BY c.conname LIMIT 1), ' NOT NULL') ELSE '' END
       || coalesce((SELECT string_agg(format(' CONSTRAINT %I %s', c.conname, pg_get_constraintdef(c.oid)), '' ORDER BY c.conname)
                    FROM pg_constraint c WHERE c.contypid = t.oid AND c.contype = 'c'), ''),
       NULL, NULL, NULL
FROM user_types t JOIN pg_type base ON base.oid = t.typbasetype
LEFT JOIN pg_collation coll ON coll.oid = t.typcollation
LEFT JOIN pg_namespace cn ON cn.oid = coll.collnamespace
WHERE t.typtype = 'd'
UNION ALL
SELECT t.typname::text, 'C', NULL, NULL,
       '(' || coalesce(string_agg(format('%I %s%s', a.attname, format_type(a.atttypid, a.atttypmod),
          CASE WHEN a.attcollation <> at.typcollation THEN format(' COLLATE %I.%I', cn.nspname, coll.collname) ELSE '' END),
          ', ' ORDER BY a.attnum) FILTER (WHERE a.attnum IS NOT NULL), '') || ')',
       NULL, NULL, NULL
FROM user_types t JOIN pg_class c ON c.oid = t.typrelid AND c.relkind = 'c'
LEFT JOIN pg_attribute a ON a.attrelid = c.oid AND a.attnum > 0 AND NOT a.attisdropped
LEFT JOIN pg_type at ON at.oid = a.atttypid
LEFT JOIN pg_collation coll ON coll.oid = a.attcollation
LEFT JOIN pg_namespace cn ON cn.oid = coll.collnamespace
WHERE t.typtype = 'c'
GROUP BY t.oid, t.typname
UNION ALL
SELECT t.typname::text, 'R', NULL, NULL,
       format('(SUBTYPE = %s, SUBTYPE_OPCLASS = %I.%I', format_type(r.rngsubtype, NULL), opn.nspname, op.opcname)
       || CASE WHEN coll.oid IS NOT NULL THEN format(', COLLATION = %I.%I', cn.nspname, coll.collname) ELSE '' END
       || CASE WHEN canon.oid IS NOT NULL THEN format(', CANONICAL = %I.%I', canonn.nspname, canon.proname) ELSE '' END
       || CASE WHEN diff.oid IS NOT NULL THEN format(', SUBTYPE_DIFF = %I.%I', diffn.nspname, diff.proname) ELSE '' END
       || format(', MULTIRANGE_TYPE_NAME = %s)',
            CASE WHEN mt.typnamespace = t.typnamespace THEN quote_ident(mt.typname)
                 ELSE format('%I.%I', mtn.nspname, mt.typname) END),
       NULL, NULL, NULL
FROM user_types t JOIN pg_range r ON r.rngtypid = t.oid
JOIN pg_opclass op ON op.oid = r.rngsubopc
JOIN pg_namespace opn ON opn.oid = op.opcnamespace
JOIN pg_type mt ON mt.oid = r.rngmultitypid
JOIN pg_namespace mtn ON mtn.oid = mt.typnamespace
LEFT JOIN pg_collation coll ON coll.oid = r.rngcollation
LEFT JOIN pg_namespace cn ON cn.oid = coll.collnamespace
LEFT JOIN pg_proc canon ON canon.oid = r.rngcanonical
LEFT JOIN pg_namespace canonn ON canonn.oid = canon.pronamespace
LEFT JOIN pg_proc diff ON diff.oid = r.rngsubdiff
LEFT JOIN pg_namespace diffn ON diffn.oid = diff.pronamespace
WHERE t.typtype = 'r'
