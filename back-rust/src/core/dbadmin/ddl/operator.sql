SELECT jsonb_build_object(
    'name', op.oprname,
    'left', CASE WHEN lhs.oid IS NOT NULL
        THEN jsonb_build_object('schema', lhs_ns.nspname, 'name', lhs.typname) END,
    'right', jsonb_build_object('schema', rhs_ns.nspname, 'name', rhs.typname),
    'function', jsonb_build_object('schema', impl_ns.nspname, 'name', impl.proname),
    'commutator', CASE WHEN comm.oid IS NOT NULL
        THEN jsonb_build_object('schema', comm_ns.nspname, 'name', comm.oprname) END,
    'negator', CASE WHEN neg.oid IS NOT NULL
        THEN jsonb_build_object('schema', neg_ns.nspname, 'name', neg.oprname) END,
    'restriction', CASE WHEN sel.oid IS NOT NULL
        THEN jsonb_build_object('schema', sel_ns.nspname, 'name', sel.proname) END,
    'join', CASE WHEN jn.oid IS NOT NULL
        THEN jsonb_build_object('schema', jn_ns.nspname, 'name', jn.proname) END,
    'hashes', op.oprcanhash,
    'merges', op.oprcanmerge,
    'owner', pg_get_userbyid(op.oprowner),
    'comment', obj_description(op.oid, 'pg_operator')
)
FROM pg_operator op
JOIN pg_namespace ns ON ns.oid = op.oprnamespace
LEFT JOIN pg_type lhs ON lhs.oid = op.oprleft
LEFT JOIN pg_namespace lhs_ns ON lhs_ns.oid = lhs.typnamespace
JOIN pg_type rhs ON rhs.oid = op.oprright
JOIN pg_namespace rhs_ns ON rhs_ns.oid = rhs.typnamespace
JOIN pg_proc impl ON impl.oid = op.oprcode
JOIN pg_namespace impl_ns ON impl_ns.oid = impl.pronamespace
LEFT JOIN pg_operator comm ON comm.oid = op.oprcom
LEFT JOIN pg_namespace comm_ns ON comm_ns.oid = comm.oprnamespace
LEFT JOIN pg_operator neg ON neg.oid = op.oprnegate
LEFT JOIN pg_namespace neg_ns ON neg_ns.oid = neg.oprnamespace
LEFT JOIN pg_proc sel ON sel.oid = op.oprrest
LEFT JOIN pg_namespace sel_ns ON sel_ns.oid = sel.pronamespace
LEFT JOIN pg_proc jn ON jn.oid = op.oprjoin
LEFT JOIN pg_namespace jn_ns ON jn_ns.oid = jn.pronamespace
WHERE ns.nspname = $1 AND op.oid >= 16384
  AND NOT EXISTS (
    SELECT FROM pg_depend d
    WHERE d.classid = 'pg_operator'::regclass AND d.objid = op.oid AND d.deptype = 'e'
  )
