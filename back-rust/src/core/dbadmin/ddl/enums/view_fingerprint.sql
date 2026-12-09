md5(jsonb_build_array(
    to_jsonb(c),
    (SELECT jsonb_agg(to_jsonb(a) ORDER BY a.attnum) FROM pg_attribute a WHERE a.attrelid = c.oid),
    (SELECT jsonb_agg(to_jsonb(d) ORDER BY d.adnum) FROM pg_attrdef d WHERE d.adrelid = c.oid),
    (SELECT jsonb_agg(to_jsonb(r) ORDER BY r.rulename) FROM pg_rewrite r WHERE r.ev_class = c.oid),
    (SELECT jsonb_agg(to_jsonb(t) ORDER BY t.tgname) FROM pg_trigger t WHERE t.tgrelid = c.oid),
    (SELECT jsonb_agg(to_jsonb(d) ORDER BY d.classoid, d.objoid, d.objsubid)
     FROM pg_description d WHERE
        (d.classoid = 'pg_class'::regclass AND d.objoid = c.oid)
        OR (d.classoid = 'pg_rewrite'::regclass AND d.objoid IN (SELECT oid FROM pg_rewrite WHERE ev_class = c.oid))
        OR (d.classoid = 'pg_trigger'::regclass AND d.objoid IN (SELECT oid FROM pg_trigger WHERE tgrelid = c.oid))),
    (SELECT jsonb_agg(to_jsonb(s) ORDER BY s.objsubid, s.provider)
     FROM pg_seclabel s WHERE s.classoid = 'pg_class'::regclass AND s.objoid = c.oid),
    (SELECT jsonb_agg(jsonb_build_array(
         to_jsonb(i), to_jsonb(idx), obj_description(idx.oid, 'pg_class'),
         (SELECT jsonb_agg(to_jsonb(a) ORDER BY a.attnum) FROM pg_attribute a WHERE a.attrelid = idx.oid)
     ) ORDER BY idx.oid)
     FROM pg_index i JOIN pg_class idx ON idx.oid = i.indexrelid WHERE i.indrelid = c.oid),
    (SELECT jsonb_agg(to_jsonb(d) ORDER BY d.refobjid)
     FROM pg_depend d WHERE d.classid = 'pg_class'::regclass AND d.objid = c.oid
     AND d.refclassid = 'pg_extension'::regclass AND d.deptype = 'x'),
    (SELECT to_jsonb(toast.reloptions) FROM pg_class toast WHERE toast.oid = c.reltoastrelid)
)::text)
