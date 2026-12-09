# Run inside the DbAdmin PostgreSQL test harness with its database and dbadmin helpers.

(
database <<'SQL' >/dev/null
CREATE SCHEMA policy_change_fixture;
CREATE ROLE policy_original_reader NOLOGIN;
CREATE ROLE "policy reader, revised" NOLOGIN;
CREATE TABLE policy_change_fixture.items (id integer PRIMARY KEY, label text NOT NULL);
INSERT INTO policy_change_fixture.items VALUES (1, 'source one'), (2, 'source two');
GRANT USAGE ON SCHEMA policy_change_fixture TO policy_original_reader, "policy reader, revised";
GRANT SELECT, UPDATE ON policy_change_fixture.items TO policy_original_reader, "policy reader, revised";
ALTER TABLE policy_change_fixture.items ENABLE ROW LEVEL SECURITY;
CREATE POLICY "visible, rows" ON policy_change_fixture.items FOR ALL TO policy_original_reader
    USING (id = 1) WITH CHECK (label <> 'old forbidden');
CREATE POLICY "outside scope" ON policy_change_fixture.items FOR SELECT TO policy_original_reader USING (id = 1);
COMMENT ON POLICY "visible, rows" ON policy_change_fixture.items IS 'Operator note with a quote: ''example''';
SQL

primary_metadata="SELECT oid, obj_description(oid, 'pg_policy') FROM pg_policy
    WHERE polrelid = 'policy_change_fixture.items'::regclass AND polname = 'visible, rows'"
other_metadata="SELECT oid, pg_get_expr(polqual, polrelid) FROM pg_policy
    WHERE polrelid = 'policy_change_fixture.items'::regclass AND polname = 'outside scope'"
policy_identity=$(database -c "$primary_metadata")
policy_unselected=$(database -c "$other_metadata")
role_grants="SELECT has_table_privilege('policy_original_reader', 'policy_change_fixture.items', 'SELECT')
        AND has_table_privilege('policy_original_reader', 'policy_change_fixture.items', 'UPDATE'),
    has_table_privilege('policy reader, revised', 'policy_change_fixture.items', 'SELECT')
        AND has_table_privilege('policy reader, revised', 'policy_change_fixture.items', 'UPDATE')"
select_revised='SET ROLE "policy reader, revised"; SELECT id FROM policy_change_fixture.items ORDER BY id'
test "$(database -c "$role_grants")" = 't|t'
test "$(database -c "$select_revised")" = 'SET'

database <<'SQL' >/dev/null
ALTER POLICY "visible, rows" ON policy_change_fixture.items TO "policy reader, revised"
    USING (id = 2 AND label <> 'WITH CHECK (literal)') WITH CHECK (label <> 'new forbidden');
ALTER POLICY "outside scope" ON policy_change_fixture.items USING (id = 2);
SQL
policy_snapshot=$(dbadmin ddl export policy_change_fixture)
[[ "$policy_snapshot" == *'Operator note with a quote'* ]]
database <<'SQL' >/dev/null
ALTER POLICY "visible, rows" ON policy_change_fixture.items TO policy_original_reader
    USING (id = 1) WITH CHECK (label <> 'old forbidden');
ALTER POLICY "outside scope" ON policy_change_fixture.items USING (id = 1);
SQL

policy_target=$(database -v "doc=$policy_snapshot" <<'SQL'
SELECT (:'doc'::jsonb #- ARRAY['schemas','policy_change_fixture','objects',o.key,'comment'])
    || '{"filters":{"explicit":true,"policy":"visible, rows"}}'::jsonb
FROM jsonb_each(:'doc'::jsonb #> '{schemas,policy_change_fixture,objects}') o
WHERE o.value->>'name' = 'visible, rows';
SQL
)
policy_preview=$(dbadmin ddl diff - <<<"$policy_target")
[[ "$policy_preview" == *'ALTER POLICY'* && "$policy_preview" != *'DROP POLICY'* && "$policy_preview" != *'CREATE POLICY'* ]]
test "$(database -c "$select_revised")" = 'SET'
test "$(database -c "$primary_metadata")" = "$policy_identity"

policy_invalid=$(database -v "doc=$policy_target" <<'SQL'
SELECT jsonb_set(:'doc'::jsonb, ARRAY['schemas','policy_change_fixture','objects',o.key,'definition'],
    to_jsonb(replace(o.value->>'definition', 'id = 2', 'missing_id = 2')))
FROM jsonb_each(:'doc'::jsonb #> '{schemas,policy_change_fixture,objects}') o
WHERE o.value->>'name' = 'visible, rows';
SQL
)
if policy_error=$(dbadmin ddl apply - <<<"$policy_invalid" 2>&1); then
    echo 'DbAdmin unexpectedly accepted an invalid USING expression.' >&2
    exit 1
fi
[[ "$policy_error" == *'SQLSTATE 42703'* ]]
test "$(database -c "$primary_metadata")" = "$policy_identity"
test "$(database -c "$select_revised")" = 'SET'

dbadmin ddl apply - <<<"$policy_target" >/dev/null
test "$(database -c "$primary_metadata")" = "$policy_identity"
test "$(database -c "$other_metadata")" = "$policy_unselected"
test "$(database -c "$role_grants")" = 't|t'
test "$(database -c "$select_revised")" = $'SET\n2'
test "$(database -c 'SET ROLE policy_original_reader; SELECT id FROM policy_change_fixture.items ORDER BY id')" = $'SET\n1'
if policy_error=$(database -v VERBOSITY=verbose -c "SET ROLE \"policy reader, revised\";
    UPDATE policy_change_fixture.items SET label='new forbidden' WHERE id = 2" 2>&1); then
    echo 'The modified WITH CHECK unexpectedly allowed an invalid update.' >&2
    exit 1
fi
[[ "$policy_error" == *'42501'* ]]
test "$(database -c 'SET ROLE "policy reader, revised"; UPDATE policy_change_fixture.items SET label = $$retained$$ WHERE id = 2 RETURNING label')" = $'SET\nretained\nUPDATE 1'
[[ "$(dbadmin ddl apply - <<<"$policy_target")" == *'"steps": []'* ]]

policy_without_check=$(database -v "doc=$policy_target" <<'SQL'
SELECT jsonb_set(:'doc'::jsonb, ARRAY['schemas','policy_change_fixture','objects',o.key,'definition'],
    to_jsonb(regexp_replace(o.value->>'definition', ' WITH CHECK \(\(label <> .*$', '')))
FROM jsonb_each(:'doc'::jsonb #> '{schemas,policy_change_fixture,objects}') o
WHERE o.value->>'name' = 'visible, rows';
SQL
)
test "$policy_without_check" != "$policy_target"
if policy_error=$(dbadmin ddl apply - <<<"$policy_without_check" 2>&1); then
    echo 'DbAdmin unexpectedly removed a WITH CHECK expression without prune authority.' >&2
    exit 1
fi
[[ "$policy_error" == *'Removal needs explicit authorization'* ]]
test "$(database -c "$primary_metadata")" = "$policy_identity"
dbadmin ddl apply - --prune <<<"$policy_without_check" >/dev/null
test "$(database -c "SELECT polwithcheck IS NULL FROM pg_policy
    WHERE polrelid = 'policy_change_fixture.items'::regclass AND polname = 'visible, rows'")" = t
policy_identity=$(database -c "$primary_metadata")
dbadmin ddl apply - <<<"$policy_target" >/dev/null
test "$(database -c "$primary_metadata")" = "$policy_identity"

policy_replacement=${policy_target/AS PERMISSIVE FOR ALL/AS RESTRICTIVE FOR ALL}
test "$policy_replacement" != "$policy_target"
if policy_error=$(dbadmin ddl apply - <<<"$policy_replacement" 2>&1); then
    echo 'DbAdmin unexpectedly replaced a policy without prune authority.' >&2
    exit 1
fi
[[ "$policy_error" == *'Removal needs explicit authorization'* ]]
test "$(database -c "$primary_metadata")" = "$policy_identity"
dbadmin ddl apply - --prune <<<"$policy_replacement" >/dev/null
test "$(database -c "$primary_metadata")" != "$policy_identity"
[[ "$(database -c "$primary_metadata")" == *"|Operator note with a quote: 'example'" ]]
test "$(database -c "$other_metadata")" = "$policy_unselected"
test "$(database -c "$role_grants")" = 't|t'
test "$(database -c "$select_revised")" = 'SET'
[[ "$(dbadmin ddl apply - --prune <<<"$policy_replacement")" == *'"steps": []'* ]]

policy_snapshot=$(dbadmin ddl export policy_change_fixture)
policy_archive=$(dbadmin backup save policy_change_fixture)
database -c 'DROP SCHEMA policy_change_fixture CASCADE' >/dev/null 2>&1
dbadmin backup restore - <<<"$policy_archive" >/dev/null
test "$(dbadmin ddl export policy_change_fixture)" = "$policy_snapshot"
test "$(database -c 'SELECT label FROM policy_change_fixture.items WHERE id = 2')" = retained
test "$(database -c "$role_grants")" = 't|t'
echo 'PostgreSQL ALTER POLICY preserved identity, comments and grants; filters, native RLS, rollback and authorized replacement passed.'
)
