WITH members AS (SELECT unnest({relations})::oid AS oid)
SELECT jsonb_build_array(
    (SELECT jsonb_agg(jsonb_build_array(n.nspname, c.relname, c.relam, c.reltablespace)
        ORDER BY n.nspname, c.relname)
        FROM pg_class c JOIN members m ON c.oid = m.oid
        JOIN pg_namespace n ON n.oid = c.relnamespace),
    (SELECT jsonb_agg(jsonb_build_array(n.nspname, c.relname, pg_get_indexdef(i.indexrelid), i.indisvalid, i.indisreplident,
        pn.nspname, pc.relname, c.reltablespace) ORDER BY n.nspname, c.relname)
        FROM pg_index i JOIN members m ON m.oid = i.indrelid
        JOIN pg_class c ON c.oid = i.indexrelid JOIN pg_namespace n ON n.oid = c.relnamespace
        LEFT JOIN pg_inherits p ON p.inhrelid = c.oid
        LEFT JOIN pg_class pc ON pc.oid = p.inhparent LEFT JOIN pg_namespace pn ON pn.oid = pc.relnamespace),
    (SELECT jsonb_agg(jsonb_build_array(n.nspname, c.relname, k.conname, pg_get_constraintdef(k.oid), pk.conname)
        ORDER BY n.nspname, c.relname, k.conname)
        FROM pg_constraint k JOIN members m ON m.oid = k.conrelid
        JOIN pg_class c ON c.oid = k.conrelid JOIN pg_namespace n ON n.oid = c.relnamespace
        LEFT JOIN pg_constraint pk ON pk.oid = k.conparentid WHERE k.contype <> 'f'),
    (SELECT jsonb_agg(jsonb_build_array(n.nspname, c.relname, t.tgname, pg_get_triggerdef(t.oid), t.tgenabled,
        obj_description(t.oid, 'pg_trigger'))
        ORDER BY n.nspname, c.relname, t.tgname)
        FROM pg_trigger t JOIN members m ON m.oid = t.tgrelid
        JOIN pg_class c ON c.oid = t.tgrelid JOIN pg_namespace n ON n.oid = c.relnamespace
        WHERE NOT t.tgisinternal)
)::text
