WITH families AS (
    SELECT f.oid, f.opfname, f.opfowner, m.amname
    FROM pg_opfamily f
    JOIN pg_namespace n ON n.oid = f.opfnamespace
    JOIN pg_am m ON m.oid = f.opfmethod
    WHERE n.nspname = $1 AND f.oid >= 16384
      AND NOT EXISTS (SELECT FROM pg_depend d WHERE d.classid = 'pg_opfamily'::regclass
                      AND d.objid = f.oid AND d.deptype = 'e')
), classes AS (
    SELECT c.oid, c.opcname, c.opcowner, c.opcdefault, m.amname,
           jsonb_build_object('schema', fn.nspname, 'name', f.opfname) AS family,
           jsonb_build_object('schema', tn.nspname, 'name', t.typname) AS input,
           CASE WHEN st.oid IS NOT NULL
                THEN jsonb_build_object('schema', stn.nspname, 'name', st.typname) END AS storage
    FROM pg_opclass c
    JOIN pg_namespace n ON n.oid = c.opcnamespace
    JOIN pg_am m ON m.oid = c.opcmethod
    JOIN pg_opfamily f ON f.oid = c.opcfamily
    JOIN pg_namespace fn ON fn.oid = f.opfnamespace
    JOIN pg_type t ON t.oid = c.opcintype
    JOIN pg_namespace tn ON tn.oid = t.typnamespace
    LEFT JOIN pg_type st ON st.oid = c.opckeytype
    LEFT JOIN pg_namespace stn ON stn.oid = st.typnamespace
    WHERE n.nspname = $1 AND c.oid >= 16384
      AND NOT EXISTS (SELECT FROM pg_depend d WHERE d.classid = 'pg_opclass'::regclass
                      AND d.objid = c.oid AND d.deptype = 'e')
), owners AS (
    SELECT 'pg_opfamily'::regclass::oid AS catalog, oid FROM families
    UNION ALL SELECT 'pg_opclass'::regclass::oid, oid FROM classes
), members AS (
    SELECT owner.catalog, owner.oid,
           jsonb_strip_nulls(jsonb_build_object(
               'kind', 'operator', 'number', a.amopstrategy,
               'left', jsonb_build_object('schema', ln.nspname, 'name', l.typname),
               'right', jsonb_build_object('schema', rn.nspname, 'name', r.typname),
               'operator', jsonb_build_object('schema', pn.nspname, 'name', p.oprname),
               'order_by', CASE WHEN sf.oid IS NOT NULL
                  THEN jsonb_build_object('schema', sfn.nspname, 'name', sf.opfname) END
           )) AS value
    FROM owners owner
    JOIN pg_depend d ON d.refclassid = owner.catalog AND d.refobjid = owner.oid
      AND d.classid = 'pg_amop'::regclass AND d.deptype = CASE owner.catalog
          WHEN 'pg_opclass'::regclass THEN 'i'::"char" ELSE 'a'::"char" END
    JOIN pg_amop a ON a.oid = d.objid
    JOIN pg_type l ON l.oid = a.amoplefttype
    JOIN pg_namespace ln ON ln.oid = l.typnamespace
    JOIN pg_type r ON r.oid = a.amoprighttype
    JOIN pg_namespace rn ON rn.oid = r.typnamespace
    JOIN pg_operator p ON p.oid = a.amopopr
    JOIN pg_namespace pn ON pn.oid = p.oprnamespace
    LEFT JOIN pg_opfamily sf ON sf.oid = a.amopsortfamily
    LEFT JOIN pg_namespace sfn ON sfn.oid = sf.opfnamespace
    UNION ALL
    SELECT owner.catalog, owner.oid, jsonb_build_object(
               'kind', 'function', 'number', a.amprocnum,
               'left', jsonb_build_object('schema', ln.nspname, 'name', l.typname),
               'right', jsonb_build_object('schema', rn.nspname, 'name', r.typname),
               'function', jsonb_build_object('schema', pn.nspname, 'name', p.proname),
               'arguments', coalesce((
                   SELECT jsonb_agg(jsonb_build_object('schema', tn.nspname, 'name', t.typname) ORDER BY argument.position)
                   FROM unnest(p.proargtypes) WITH ORDINALITY AS argument(oid, position)
                   JOIN pg_type t ON t.oid = argument.oid
                   JOIN pg_namespace tn ON tn.oid = t.typnamespace
               ), '[]'::jsonb))
    FROM owners owner
    JOIN pg_depend d ON d.refclassid = owner.catalog AND d.refobjid = owner.oid
      AND d.classid = 'pg_amproc'::regclass AND d.deptype = CASE owner.catalog
          WHEN 'pg_opclass'::regclass THEN 'i'::"char" ELSE 'a'::"char" END
    JOIN pg_amproc a ON a.oid = d.objid
    JOIN pg_type l ON l.oid = a.amproclefttype
    JOIN pg_namespace ln ON ln.oid = l.typnamespace
    JOIN pg_type r ON r.oid = a.amprocrighttype
    JOIN pg_namespace rn ON rn.oid = r.typnamespace
    JOIN pg_proc p ON p.oid = a.amproc
    JOIN pg_namespace pn ON pn.oid = p.pronamespace
), grouped AS (
    SELECT catalog, oid, jsonb_agg(value ORDER BY value->>'kind', (value->>'number')::integer, value) AS members
    FROM members GROUP BY catalog, oid
)
SELECT false, jsonb_build_object(
    'name', f.opfname, 'method', f.amname, 'owner', pg_get_userbyid(f.opfowner),
    'comment', obj_description(f.oid, 'pg_opfamily'), 'members', coalesce(g.members, '[]'::jsonb))
FROM families f
LEFT JOIN grouped g ON g.catalog = 'pg_opfamily'::regclass AND g.oid = f.oid
UNION ALL
SELECT true, jsonb_build_object(
    'name', c.opcname, 'method', c.amname, 'owner', pg_get_userbyid(c.opcowner),
    'comment', obj_description(c.oid, 'pg_opclass'), 'members', coalesce(g.members, '[]'::jsonb),
    'family', c.family, 'input', c.input, 'default', c.opcdefault, 'storage', c.storage)
FROM classes c
LEFT JOIN grouped g ON g.catalog = 'pg_opclass'::regclass AND g.oid = c.oid
