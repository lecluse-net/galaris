# Run after the first Rust synchronization, on a disposable model database.

# PostgreSQL leaves an owned serial sequence's name untouched on a table rename.
# Simulate that historical shape on an already converged model.
database -c 'ALTER SEQUENCE public.agent_groups_id_seq RENAME TO "fixture legacy\group sequence"' >/dev/null
sequence_identity=$(database -c "SELECT 'public.\"fixture legacy\group sequence\"'::regclass::oid,
    nextval('public.\"fixture legacy\group sequence\"'), true")
test -n "$sequence_identity"

database -c 'CREATE SEQUENCE public.agent_groups_id_seq AS integer' >/dev/null
if collision=$(dbadmin synchronize --mode test --dry-run 2>&1); then
    echo 'DbAdmin incorrectly accepted an occupied serial sequence name' >&2
    exit 1
fi
[[ "$collision" == *'Removal needs explicit authorization'*'fixture legacy\group sequence'* ]]
database -c 'DROP SEQUENCE public.agent_groups_id_seq' >/dev/null

database <<'SQL' >/dev/null
CREATE SEQUENCE public.fixture_extra_group_sequence AS integer OWNED BY public.agent_groups.id;
ALTER EXTENSION vector ADD SEQUENCE public.fixture_extra_group_sequence;
SQL
if ambiguous=$(dbadmin synchronize --mode test --dry-run 2>&1); then
    echo 'DbAdmin incorrectly accepted ambiguous sequence ownership' >&2
    exit 1
fi
[[ "$ambiguous" == *'Removal needs explicit authorization'*'fixture legacy\group sequence'* ]]
database <<'SQL' >/dev/null
ALTER EXTENSION vector DROP SEQUENCE public.fixture_extra_group_sequence;
DROP SEQUENCE public.fixture_extra_group_sequence;
SQL

database -c 'ALTER TABLE ONLY public.agent_groups ALTER COLUMN id SET DEFAULT 1' >/dev/null
if unrelated=$(dbadmin synchronize --mode test --dry-run 2>&1); then
    echo 'DbAdmin incorrectly accepted ownership without a matching serial default' >&2
    exit 1
fi
[[ "$unrelated" == *'Removal needs explicit authorization'*'fixture legacy\group sequence'* ]]
database -c "ALTER TABLE ONLY public.agent_groups ALTER COLUMN id
    SET DEFAULT nextval('public.\"fixture legacy\group sequence\"')" >/dev/null

preview=$(dbadmin synchronize --mode test --dry-run)
[[ "$preview" == *'"verdict":"converged"'* && "$preview" == *'"schema_changed":true'* ]]
test "$(database -c "SELECT to_regclass('public.agent_groups_id_seq') IS NULL")" = t

applied=$(dbadmin synchronize --mode test)
[[ "$applied" == *'"verdict":"converged"'* && "$applied" == *'"schema_changed":true'* ]]
test "$(database -c "SELECT pg_get_serial_sequence('public.agent_groups','id')::regclass::oid,
    last_value, is_called FROM public.agent_groups_id_seq")" = "$sequence_identity"
test "$(database -c "SELECT pg_get_expr(adbin,adrelid) = 'nextval(''agent_groups_id_seq''::regclass)'
    FROM pg_attrdef WHERE adrelid = 'public.agent_groups'::regclass AND adnum = (
        SELECT attnum FROM pg_attribute WHERE attrelid = adrelid AND attname = 'id')")" = t
replay=$(dbadmin synchronize --mode test)
[[ "$replay" == *'"verdict":"converged"'* && "$replay" == *'"schema_changed":false'* ]]
echo 'PostgreSQL owned serial aliases converge without replacing the sequence or resetting its counter.'
