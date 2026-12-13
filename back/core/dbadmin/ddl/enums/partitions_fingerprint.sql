WITH members AS (SELECT unnest({relations})::oid AS oid), partition_relations AS (
    SELECT oid FROM members
    UNION ALL SELECT i.indexrelid FROM pg_index i JOIN members m ON m.oid = i.indrelid
)
SELECT jsonb_build_array(
    (SELECT jsonb_agg(jsonb_build_array(c.oid, c.relname, c.relnamespace, c.relowner, c.relacl,
        c.relkind, c.relpersistence, c.relam, c.reloptions, c.reltablespace, c.relrowsecurity,
        c.relforcerowsecurity, c.relreplident, c.relpartbound, obj_description(c.oid, 'pg_class'),
        toast.reloptions)
        ORDER BY c.oid) FROM pg_class c JOIN members m ON c.oid = m.oid
        LEFT JOIN pg_class toast ON toast.oid = c.reltoastrelid),
    (SELECT jsonb_agg(to_jsonb(p) ORDER BY p.partrelid)
        FROM pg_partitioned_table p JOIN members m ON p.partrelid = m.oid),
    (SELECT jsonb_agg(to_jsonb(i) ORDER BY i.inhrelid, i.inhparent)
        FROM pg_inherits i WHERE i.inhrelid IN (SELECT oid FROM partition_relations)
                           OR i.inhparent IN (SELECT oid FROM partition_relations)),
    (SELECT jsonb_agg(jsonb_build_array(to_jsonb(a), d.adbin, col_description(a.attrelid, a.attnum))
        ORDER BY a.attrelid, a.attnum) FROM pg_attribute a JOIN members m ON a.attrelid = m.oid
        LEFT JOIN pg_attrdef d ON d.adrelid = a.attrelid AND d.adnum = a.attnum WHERE a.attnum > 0),
    (SELECT jsonb_agg(to_jsonb(k) ORDER BY k.oid) FROM pg_constraint k
        WHERE k.conrelid IN (SELECT oid FROM members) OR k.confrelid IN (SELECT oid FROM members)),
    (SELECT jsonb_agg(jsonb_build_array(to_jsonb(t), obj_description(t.oid, 'pg_trigger')) ORDER BY t.oid)
        FROM pg_trigger t JOIN members m ON t.tgrelid = m.oid),
    (SELECT jsonb_agg(to_jsonb(p) ORDER BY p.oid)
        FROM pg_policy p JOIN members m ON p.polrelid = m.oid),
    (SELECT jsonb_agg(to_jsonb(r) ORDER BY r.oid)
        FROM pg_rewrite r JOIN members m ON r.ev_class = m.oid),
    (SELECT jsonb_agg(jsonb_build_array(to_jsonb(i), c.relname, c.reloptions, c.reltablespace) ORDER BY i.indexrelid)
        FROM pg_index i JOIN members m ON i.indrelid = m.oid JOIN pg_class c ON c.oid = i.indexrelid)
    , (SELECT jsonb_agg(jsonb_build_array(to_jsonb(s), c.relname, c.relowner, c.relacl, d.refobjid, d.refobjsubid)
        ORDER BY s.seqrelid) FROM pg_sequence s JOIN pg_class c ON c.oid = s.seqrelid
        JOIN pg_depend d ON d.classid = 'pg_class'::regclass AND d.objid = c.oid
        JOIN members m ON m.oid = d.refobjid
        WHERE d.refclassid = 'pg_class'::regclass AND d.refobjsubid > 0 AND d.deptype IN ('a', 'i'))
)::text
