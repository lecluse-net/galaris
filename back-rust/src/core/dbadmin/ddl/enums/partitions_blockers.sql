WITH members AS (SELECT unnest($1::bigint[])::oid AS oid),
relations AS (
    SELECT c.* FROM pg_class c JOIN members m ON m.oid = c.oid
),
attachments AS (
    SELECT i.indexrelid AS oid FROM pg_index i JOIN members m ON m.oid = i.indrelid
    UNION
    SELECT d.objid FROM pg_depend d JOIN members m ON m.oid = d.refobjid
    JOIN pg_class c ON c.oid = d.objid AND c.relkind = 'S'
    WHERE d.classid = 'pg_class'::regclass AND d.refclassid = 'pg_class'::regclass
      AND d.refobjsubid > 0 AND d.deptype IN ('a', 'i')
),
unsupported AS (
    SELECT 'a view or materialized view depends on the partition tree' AS reason
    WHERE EXISTS (
        SELECT FROM pg_depend d
        JOIN pg_rewrite r ON d.classid = 'pg_rewrite'::regclass AND r.oid = d.objid
        JOIN pg_class v ON v.oid = r.ev_class AND v.relkind IN ('v', 'm')
        WHERE d.refclassid = 'pg_class'::regclass AND d.refobjid IN (SELECT oid FROM members)
    )
    UNION ALL SELECT 'the partition tree participates in logical replication'
    WHERE EXISTS (
        SELECT FROM pg_publication_tables p JOIN pg_namespace n ON n.nspname = p.schemaname
        JOIN relations c ON c.relnamespace = n.oid AND c.relname = p.tablename
    ) OR EXISTS (
        SELECT FROM pg_subscription_rel s JOIN members m ON m.oid = s.srrelid
    )
    UNION ALL SELECT 'a partition is pending detach'
    WHERE EXISTS (
        SELECT FROM pg_inherits i JOIN members m ON m.oid IN (i.inhrelid, i.inhparent)
        WHERE i.inhdetachpending
    )
    UNION ALL SELECT 'the partition tree uses storage settings outside the supported replay'
    WHERE EXISTS (
        SELECT FROM relations c
        WHERE c.reloftype <> 0
    ) OR EXISTS (
        SELECT FROM pg_attribute a JOIN relations c ON a.attrelid = c.oid
        CROSS JOIN LATERAL pg_options_to_table(a.attoptions) option
        WHERE a.attnum > 0 AND NOT a.attisdropped
          AND starts_with(option.option_name, 'pg_') AND option.option_name <> 'pg_attver'
    )
    UNION ALL SELECT 'attached metadata is outside the supported replay'
    WHERE EXISTS (
        SELECT FROM pg_statistic_ext s JOIN members m ON m.oid = s.stxrelid
    ) OR EXISTS (
        SELECT FROM pg_index i JOIN members m ON m.oid = i.indrelid
        JOIN pg_class c ON c.oid = i.indexrelid
        WHERE (NOT i.indisvalid AND c.relkind <> 'I')
           OR NOT i.indisready OR NOT i.indislive OR i.indisclustered
    ) OR EXISTS (
        SELECT FROM pg_class c JOIN attachments a ON a.oid = c.oid
        WHERE obj_description(c.oid, 'pg_class') IS NOT NULL
    ) OR EXISTS (
        SELECT FROM pg_constraint k JOIN members m ON m.oid = k.conrelid
        WHERE k.contype <> 'f' AND obj_description(k.oid, 'pg_constraint') IS NOT NULL
    ) OR EXISTS (
        SELECT FROM pg_trigger t JOIN members m ON m.oid = t.tgrelid
        WHERE obj_description(t.oid, 'pg_trigger') IS NOT NULL
          AND (t.tgparentid = 0 OR t.tgisinternal OR (t.tgtype & 1) = 0)
    ) OR EXISTS (
        SELECT FROM pg_policy p JOIN members m ON m.oid = p.polrelid
        WHERE obj_description(p.oid, 'pg_policy') IS NOT NULL
    ) OR EXISTS (
        SELECT FROM pg_rewrite r JOIN members m ON m.oid = r.ev_class
        WHERE obj_description(r.oid, 'pg_rewrite') IS NOT NULL
    ) OR EXISTS (
        SELECT FROM relations c
        WHERE obj_description(c.reltype, 'pg_type') IS NOT NULL
    ) OR EXISTS (
        SELECT FROM pg_seclabel s WHERE s.classoid = 'pg_class'::regclass
          AND s.objoid IN (SELECT oid FROM members UNION SELECT oid FROM attachments)
    ) OR EXISTS (
        SELECT FROM pg_depend d
        WHERE d.classid = 'pg_class'::regclass AND d.deptype = 'e'
          AND d.objid IN (SELECT oid FROM members UNION SELECT oid FROM attachments)
    )
)
SELECT reason FROM unsupported LIMIT 1
