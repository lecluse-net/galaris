, identities AS (
    SELECT c.oid,
           jsonb_build_array(n.nspname, r.relname) AS source,
           jsonb_build_array(rn.nspname, rr.relname) AS target,
           jsonb_build_array(ixn.nspname, ix.relname) AS target_index
    FROM member c
    JOIN pg_class r ON r.oid = c.conrelid
    JOIN pg_namespace n ON n.oid = r.relnamespace
    JOIN pg_class rr ON rr.oid = c.confrelid
    JOIN pg_namespace rn ON rn.oid = rr.relnamespace
    LEFT JOIN pg_class ix ON ix.oid = c.conindid
    LEFT JOIN pg_namespace ixn ON ixn.oid = ix.relnamespace
)
SELECT jsonb_agg(jsonb_build_array(
    to_jsonb(c) - ARRAY[
        'oid', 'conname', 'conparentid', 'conindid',
        'conrelid', 'confrelid', 'conkey', 'confkey', 'confdelsetcols'
    ]::text[],
    i.source, i.target, i.target_index, parent.source, parent.target,
    pg_get_constraintdef(c.oid, false)
) ORDER BY i.source, i.target)::text
FROM member c JOIN identities i ON i.oid = c.oid
LEFT JOIN identities parent ON parent.oid = c.conparentid
