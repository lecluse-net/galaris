# Run inside the DbAdmin PostgreSQL test harness with a Python reference image.

legacy_image=$(docker image inspect --format '{{.Id}}' -- "$RUST_DBADMIN_LEGACY_IMAGE")
database -c 'CREATE DATABASE rust_legacy' >/dev/null
legacy_settings=(
    -e TMPDIR=/scratch -e APP_ENV=test -e LOGFIRE_TOKEN= -e LOGFIRE_SEND_TO_LOGFIRE=false
    -e POSTGRES_HOST=postgres -e POSTGRES_DB=rust_legacy -e POSTGRES_USER=rust_test
    -e 'POSTGRES_PASSWORD=synthetic@rust:test/only'
    -e 'ENCRYPTION_MASTER_KEY=synthetic legacy master passphrase 01'
)
docker run --rm --network "$GALARIS_RUST_TEST_NETWORK" --tmpfs /scratch:mode=1777 \
    "${legacy_settings[@]}" --entrypoint python -w /app "$legacy_image" \
    -m core.dbadmin synchronize --mode test >/dev/null
database -d rust_legacy <<'SQL' >/dev/null
INSERT INTO public.params(name,value) VALUES ('SYNTHETIC_HISTORICAL_MARKER','retained');
WITH fixture_user AS (
    INSERT INTO public.users (email,hashed_password,is_active)
    VALUES ('legacy-dbadmin@example.invalid','synthetic',true)
    RETURNING id
), fixture_role AS (
    INSERT INTO public.roles(code,display_name) VALUES ('legacy_dbadmin_fixture','Legacy DbAdmin fixture')
    RETURNING id
)
INSERT INTO public.assignments (user_id,role_id,is_default)
SELECT fixture_user.id, fixture_role.id, true FROM fixture_user CROSS JOIN fixture_role;
SQL
legacy_conversation_flag=$(database -d rust_legacy -c "SELECT EXISTS (
    SELECT FROM pg_catalog.pg_attribute
    WHERE attrelid=to_regclass('public.tools') AND attname='conversation_enabled' AND NOT attisdropped)")

legacy_dbadmin() {
    "${compose[@]}" exec -T -e POSTGRES_DB=rust_legacy backend galaris-backend dbadmin "$@"
}
legacy_rust() {
    legacy_dbadmin synchronize --mode test "$@"
}
legacy_assignment() {
    database -d rust_legacy -c "SELECT u.id, r.id, u.email, r.code, a.is_default
      FROM public.assignments a JOIN public.users u ON a.user_id=u.id JOIN public.roles r ON a.role_id=r.id
      WHERE u.email='legacy-dbadmin@example.invalid'"
}
legacy_signing_key() {
    database -d rust_legacy -c "SELECT value FROM public.params WHERE name='AUTH_SECRET_KEY'"
}
assert_legacy_state() {
    test "$(legacy_assignment)" = "$legacy_identity"
    test "$(legacy_signing_key)" = "$legacy_key"
    test "$(database -d rust_legacy -c "SELECT value FROM public.params WHERE name='SYNTHETIC_HISTORICAL_MARKER'")" = retained
}
assert_conversation_policy_schema() {
    if [[ "$legacy_conversation_flag" == t ]]; then
        test "$(database -d rust_legacy -c "SELECT to_regclass('public.tools') IS NULL
            AND EXISTS (SELECT FROM pg_catalog.pg_attribute WHERE attrelid='public.services'::regclass
                AND attname='conversation_tools' AND atttypid='jsonb'::regtype AND attnotnull AND NOT attisdropped)
            AND NOT EXISTS (SELECT FROM pg_catalog.pg_attribute WHERE attrelid='public.services'::regclass
                AND attname='conversation_enabled' AND NOT attisdropped)")" = t
    fi
}

legacy_identity=$(legacy_assignment)
legacy_key=$(legacy_signing_key)
test -n "$legacy_identity"
test -n "$legacy_key"
if [[ "$legacy_conversation_flag" == t ]]; then
    legacy_schema=$(legacy_dbadmin ddl export public)
    legacy_preview=$(legacy_rust --dry-run)
    [[ "$legacy_preview" == *'"verdict":"converged"'* && "$legacy_preview" == *'"schema_changed":true'* &&
       "$legacy_preview" == *'"schema_projections":['*'"app.services.rename_domain"'* && "$legacy_preview" != *'"actions":'* ]]
    test "$(legacy_dbadmin ddl export public)" = "$legacy_schema"
    assert_legacy_state
fi
if ! initial=$(legacy_rust); then
    assert_legacy_state
    printf 'Rust DbAdmin could not converge from the populated Python image %s.\n%s\n' "$legacy_image" "$initial" >&2
    exit 1
fi
[[ "$initial" == *'"verdict":"converged"'* ]]
assert_legacy_state
assert_conversation_policy_schema
repeat=$(legacy_rust)
[[ "$repeat" == *'"verdict":"converged"'* && "$repeat" == *'"schema_changed":false'* ]]
assert_legacy_state
assert_conversation_policy_schema
echo "Rust DbAdmin migrated the populated Python image $legacy_image and preserved the user, role, assignment, configured parameter and signing key."
