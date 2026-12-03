WITH public_tables AS (
    SELECT rel.oid, rel.relname
    FROM pg_catalog.pg_class rel
    JOIN pg_catalog.pg_namespace ns ON ns.oid = rel.relnamespace
    WHERE ns.nspname = $1::text
      AND rel.relkind IN ('r', 'p', 'f')
      AND rel.relpersistence <> 't'
),
visible_columns AS (
    SELECT table_name, column_name, ordinal_position, is_nullable = 'YES' AS nullable
    FROM information_schema.columns
    WHERE table_schema = $1::text
      AND EXISTS (SELECT 1 FROM public_tables rel WHERE rel.relname = table_name)
),
column_types AS (
    SELECT col.table_name, col.column_name,
           CASE
               WHEN typ.typtype IN ('d', 'e') THEN formatted.name
               WHEN ns.nspname = 'public' AND typ.typname = 'vector'
                   AND pg_catalog.pg_type_is_visible(typ.oid) THEN 'public.' || formatted.name
               WHEN formatted.name IN ('hstore', 'citext') THEN formatted.name
               WHEN ns.nspname = 'pg_catalog' THEN CASE typ.typname
                   -- Keep the type spelling used by existing transition predicates.
                   WHEN 'varchar' THEN replace(formatted.name, 'character varying', 'varchar')
                   WHEN 'bpchar' THEN
                       CASE WHEN formatted.name LIKE 'character%'
                           THEN replace(formatted.name, 'character', 'char')
                       END
                   WHEN 'char' THEN 'varchar'
                   WHEN 'name' THEN 'varchar'
                   WHEN 'numeric' THEN replace(formatted.name, ',', ', ')
                   WHEN 'interval' THEN replace(formatted.name, '(', ' (')
                   ELSE CASE WHEN typ.typname IN (
                       'int2', 'int4', 'int8', 'float4', 'float8', 'bool', 'bytea',
                       'text', 'json', 'jsonb', 'uuid', 'date', 'timestamp', 'timestamptz',
                       'time', 'timetz', 'inet', 'cidr', 'macaddr', 'macaddr8', 'bit', 'varbit',
                       'money', 'oid', 'regclass', 'tsvector', 'int4range', 'int8range',
                       'numrange', 'daterange', 'tsrange', 'tstzrange', 'int4multirange',
                       'int8multirange', 'nummultirange', 'datemultirange', 'tsmultirange',
                       'tstzmultirange'
                   ) THEN formatted.name END
               END
           END
           || CASE WHEN element.oid IS NOT NULL THEN '[]' ELSE '' END
           || CASE WHEN ns.nspname = 'pg_catalog'
                    AND typ.typname IN ('varchar', 'bpchar', 'char', 'name', 'text')
                    AND coll.oid IS NOT NULL
                   THEN ' COLLATE "' || coll.collname || '"'
                   ELSE ''
              END AS definition
    FROM visible_columns col
    JOIN public_tables rel ON rel.relname = col.table_name
    JOIN pg_catalog.pg_attribute attr ON attr.attrelid = rel.oid AND attr.attname = col.column_name
    JOIN pg_catalog.pg_type declared ON declared.oid = attr.atttypid
    LEFT JOIN pg_catalog.pg_type element ON element.oid = declared.typelem AND element.typarray = declared.oid
    JOIN pg_catalog.pg_type typ ON typ.oid = COALESCE(element.oid, declared.oid)
    JOIN pg_catalog.pg_namespace ns ON ns.oid = typ.typnamespace
    LEFT JOIN pg_catalog.pg_collation coll ON coll.oid = attr.attcollation AND coll.oid <> declared.typcollation
    CROSS JOIN LATERAL (SELECT pg_catalog.format_type(typ.oid, attr.atttypmod) AS name) formatted
),
column_defaults AS (
    SELECT rel.relname AS table_name, attr.attname AS column_name,
           COALESCE(
               pg_catalog.pg_get_expr(def.adbin, def.adrelid),
               CASE WHEN typ.typtype = 'd' THEN typ.typdefault END
           ) AS expression
    FROM public_tables rel
    JOIN pg_catalog.pg_attribute attr ON attr.attrelid = rel.oid
    JOIN pg_catalog.pg_type typ ON typ.oid = attr.atttypid
    LEFT JOIN pg_catalog.pg_attrdef def ON def.adrelid = rel.oid AND def.adnum = attr.attnum
    WHERE attr.attnum > 0 AND NOT attr.attisdropped AND attr.attgenerated = ''
),
foreign_keys AS (
    SELECT rel.relname AS table_name, con.conname AS constraint_name,
           columns.local_names, remote.relname AS remote_table, columns.remote_names,
           pg_catalog.jsonb_strip_nulls(pg_catalog.jsonb_build_object(
               'onupdate', CASE con.confupdtype
                   WHEN 'r' THEN 'RESTRICT' WHEN 'c' THEN 'CASCADE'
                   WHEN 'n' THEN 'SET NULL' WHEN 'd' THEN 'SET DEFAULT'
               END,
               'ondelete', CASE con.confdeltype
                   WHEN 'r' THEN 'RESTRICT' WHEN 'c' THEN 'CASCADE'
                   WHEN 'n' THEN 'SET NULL' WHEN 'd' THEN 'SET DEFAULT'
               END,
               'deferrable', CASE WHEN con.condeferrable THEN true END,
               'initially', CASE WHEN con.condeferred THEN 'DEFERRED' END,
               'match', CASE con.confmatchtype WHEN 'f' THEN 'FULL' WHEN 'p' THEN 'PARTIAL' END
           )) AS options
    FROM public_tables rel
    JOIN pg_catalog.pg_constraint con ON con.conrelid = rel.oid AND con.contype = 'f'
    JOIN pg_catalog.pg_class remote ON remote.oid = con.confrelid
    CROSS JOIN LATERAL (
        SELECT pg_catalog.json_agg(local_column.attname ORDER BY keys.position) AS local_names,
               pg_catalog.json_agg(remote_column.attname ORDER BY keys.position) AS remote_names
        FROM pg_catalog.generate_subscripts(con.conkey, 1) AS keys(position)
        JOIN pg_catalog.pg_attribute local_column
          ON local_column.attrelid = con.conrelid AND local_column.attnum = con.conkey[keys.position]
        JOIN pg_catalog.pg_attribute remote_column
          ON remote_column.attrelid = con.confrelid AND remote_column.attnum = con.confkey[keys.position]
    ) columns
),
index_definitions AS (
    SELECT rel.relname AS table_name, index_rel.relname AS index_name,
           pg_catalog.json_build_object(
               'unique', idx.indisunique,
               'using', method.amname,
               'where', COALESCE(pg_catalog.pg_get_expr(idx.indpred, idx.indrelid), ''),
               'storage', COALESCE(index_rel.reloptions, ARRAY[]::text[]),
               'nulls_not_distinct', idx.indnullsnotdistinct,
               'elements', columns.elements,
               'include', COALESCE(columns.included, '[]'::json)
           ) AS definition
    FROM public_tables rel
    JOIN pg_catalog.pg_index idx ON idx.indrelid = rel.oid
    JOIN pg_catalog.pg_class index_rel ON index_rel.oid = idx.indexrelid
    JOIN pg_catalog.pg_am method ON method.oid = index_rel.relam
    CROSS JOIN LATERAL (
        SELECT pg_catalog.json_agg(pg_catalog.json_build_object(
                   'name', CASE WHEN idx.indkey[keys.position] = 0
                       THEN pg_catalog.pg_get_indexdef(idx.indexrelid, keys.position + 1, true)
                       ELSE attr.attname::text
                   END,
                   'expression', idx.indkey[keys.position] = 0,
                   'flags', COALESCE(idx.indoption[keys.position], 0),
                   'opclass', opclass.opcname,
                   'default_opclass', opclass.opcdefault
               ) ORDER BY keys.position)
               FILTER (WHERE keys.position < idx.indnkeyatts) AS elements,
               pg_catalog.json_agg(attr.attname ORDER BY keys.position)
               FILTER (WHERE keys.position >= idx.indnkeyatts) AS included
        FROM pg_catalog.generate_subscripts(idx.indkey, 1) AS keys(position)
        LEFT JOIN pg_catalog.pg_attribute attr
          ON attr.attrelid = idx.indrelid AND attr.attnum = idx.indkey[keys.position]
        LEFT JOIN pg_catalog.pg_opclass opclass ON opclass.oid = idx.indclass[keys.position]
    ) columns
    WHERE NOT idx.indisprimary
      AND NOT EXISTS (
          SELECT 1 FROM pg_catalog.pg_constraint con
          WHERE con.conrelid = idx.indrelid AND con.conindid = idx.indexrelid
            AND con.contype IN ('p', 'u', 'x')
      )
)
SELECT pg_catalog.json_build_object(
    'columns', COALESCE((
        SELECT pg_catalog.json_agg(pg_catalog.json_build_array(
                   col.table_name, col.column_name, col.nullable, typ.definition)
                   ORDER BY col.table_name, col.ordinal_position)
        FROM visible_columns col
        LEFT JOIN column_types typ USING (table_name, column_name)
    ), '[]'::json),
    'enums', COALESCE((
        SELECT pg_catalog.json_agg(pg_catalog.json_build_array(t.typname, e.enumlabel)
                                    ORDER BY t.typname, e.enumsortorder)
        FROM pg_catalog.pg_type t
        JOIN pg_catalog.pg_enum e ON e.enumtypid = t.oid
        JOIN pg_catalog.pg_namespace n ON n.oid = t.typnamespace
        WHERE n.nspname = $1::text
    ), '[]'::json),
    'constraints', COALESCE((
        SELECT pg_catalog.json_agg(pg_catalog.json_build_array(
                   rel.relname, con.conname, con.contype::text,
                   pg_catalog.pg_get_constraintdef(con.oid, true), con.convalidated)
                   ORDER BY rel.relname, con.conname)
        FROM pg_catalog.pg_constraint con
        JOIN pg_catalog.pg_class rel ON rel.oid = con.conrelid
        JOIN pg_catalog.pg_namespace ns ON ns.oid = rel.relnamespace
        WHERE ns.nspname = $1::text AND con.contype IN ('c', 'x')
    ), '[]'::json),
    'defaults', COALESCE((
        SELECT pg_catalog.json_agg(pg_catalog.json_build_array(table_name, column_name, expression)
                                    ORDER BY table_name, column_name)
        FROM column_defaults
        WHERE expression IS NOT NULL
    ), '[]'::json),
    'foreign_keys', COALESCE((
        SELECT pg_catalog.json_agg(pg_catalog.json_build_array(
                   table_name, constraint_name, local_names, remote_table, remote_names, options)
                   ORDER BY table_name, constraint_name)
        FROM foreign_keys
    ), '[]'::json),
    'generated', COALESCE((
        SELECT pg_catalog.json_agg(pg_catalog.json_build_array(
                   rel.relname, attr.attname, pg_catalog.pg_get_expr(def.adbin, def.adrelid))
                   ORDER BY rel.relname, attr.attname)
        FROM public_tables rel
        JOIN pg_catalog.pg_attribute attr ON attr.attrelid = rel.oid
        LEFT JOIN pg_catalog.pg_attrdef def ON def.adrelid = rel.oid AND def.adnum = attr.attnum
        WHERE attr.attnum > 0 AND NOT attr.attisdropped
          AND (attr.attgenerated <> '' OR attr.attidentity <> '')
    ), '[]'::json),
    'tables', COALESCE((
        SELECT pg_catalog.json_agg(relname ORDER BY relname) FROM public_tables
    ), '[]'::json),
    'indexes', COALESCE((
        SELECT pg_catalog.json_agg(pg_catalog.json_build_array(table_name, index_name, definition)
                                    ORDER BY table_name, index_name)
        FROM index_definitions
    ), '[]'::json)
)::text
