# Start with the installed schema and reintroduce synthetic historical data.
database -c 'CREATE DATABASE rust_legacy' >/dev/null
"${compose[@]}" exec -T -e POSTGRES_DB=rust_legacy backend galaris-backend dbadmin synchronize --mode test >/dev/null
# Independently generated Fernet vector, also verified by core::params::crypto.
legacy_smtp_ciphertext='gAAAAABrFDXnUCCPTwvEAHSvFUTISFUoEyexAtLqD4TdxlFyg4m4iVEkLLhhl6MuZSge-rNAYPHs6Gcmdqm2BM0WE_H3hfoVubC4p3I2Eodr78Se-uNIviK_nsqzUjF4ALHVt1PZig2I'
database -d rust_legacy -v smtp_ciphertext="$legacy_smtp_ciphertext" <<'SQL' >/dev/null
INSERT INTO public.services(code,label,description,connection_schema,can_disable)
VALUES ('conversation','Synthetic conversation','','{}',false);
INSERT INTO public.params(name,value) VALUES ('SYNTHETIC_HISTORICAL_MARKER','retained');
INSERT INTO public.params(name,value) VALUES ('PLATFORM_SMTP_PASSWORD',:'smtp_ciphertext')
ON CONFLICT(name) DO UPDATE SET value=excluded.value;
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
INSERT INTO public.role_privileges (role_id,privilege_id)
SELECT r.id,p.id FROM public.roles r CROSS JOIN public.privileges p
WHERE r.code='legacy_dbadmin_fixture' AND p.code='PARAMS_ACCESS';
INSERT INTO public.user_tokens (user_id,token_encrypted,token_hash,enabled)
SELECT id,'synthetic',encode(sha256(convert_to('ut_legacy_params_fixture','UTF8')),'hex'),true
FROM public.users WHERE email='legacy-dbadmin@example.invalid';
SQL
source back/tests/dbadmin/chat-legacy.sh
prepare_legacy_chat
chat_transfer_action='"key":"app.chat.merge_legacy_conversation","phase":"after_expand"'
legacy_work_id=00000000-0000-4000-8000-000000003498
legacy_continuation_id=00000000-0000-4000-8000-000000003499
legacy_attempt_id=00000000-0000-4000-8000-00000000349a
legacy_lease_id=00000000-0000-4000-8000-00000000349b
legacy_work_family=$(database -d rust_legacy -c "SELECT CASE
    WHEN to_regclass('public.tasks') IS NOT NULL AND to_regclass('public.work') IS NULL THEN 'task'
    WHEN to_regclass('public.work') IS NOT NULL AND to_regclass('public.tasks') IS NULL THEN 'work'
    ELSE 'invalid' END")
case "$legacy_work_family" in
    task)
        legacy_work_table=tasks
        legacy_work_param=TASK_SCHEDULER_MAX_CONCURRENCY
        ;;
    work)
        legacy_work_table=work
        legacy_work_param=WORK_SCHEDULER_MAX_CONCURRENCY
        ;;
    *)
        echo 'The source database must expose exactly one Task or Work schema.' >&2
        exit 1
        ;;
esac
database -d rust_legacy -v work_table="$legacy_work_table" -v attempts="${legacy_work_family}_attempts" \
    -v work_fk="${legacy_work_family}_id" -v source="source_${legacy_work_family}_id" \
    -v work_uri="galaris://$legacy_work_family/$legacy_work_id" -v work_param="$legacy_work_param" \
    -v parent="$legacy_work_id" -v continuation="$legacy_continuation_id" \
    -v attempt="$legacy_attempt_id" -v lease="$legacy_lease_id" <<'SQL' >/dev/null
UPDATE public.params SET value='17' WHERE name=:'work_param';
INSERT INTO public.:"work_table" (id, label, status, ai, cost, data)
VALUES (:'parent', 'Synthetic legacy work', 'SUCCESS', true, 0,
        jsonb_build_object(:'source', :'parent', 'uri', :'work_uri'));
INSERT INTO public.:"work_table" (
    id, revision, label, status, ai, cost, :"source", attempt_count, lease_token, lease_owner, lease_expires_at
)
VALUES (:'continuation', 4, 'Synthetic continuation', 'EXEC', true, 0.5,
        :'parent', 1, :'lease', 'fixture-worker', '2034-01-02T03:04:05Z');
INSERT INTO public.:"attempts" (id, :"work_fk", attempt_number, phase, status, worker_id, lease_token, cost, data)
VALUES (:'attempt', :'continuation', 1, 'EXEC', 'CLAIMED', 'fixture-worker', :'lease', 0.125,
        '{"synthetic_receipt":"keep"}');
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
assert_shared_dbadmin_lock() (
    local holder_pid input output ready failure status=0
    local before
    before=$(database -d rust_legacy -c 'SELECT count(*) FROM public.dbadmin_runs')
    coproc MIGRATION_LOCK {
        database -q -d rust_legacy
    }
    holder_pid=$MIGRATION_LOCK_PID
    input=${MIGRATION_LOCK[1]}
    output=${MIGRATION_LOCK[0]}
    trap 'printf "%s\n" "\q" >&"$input" || true; wait "$holder_pid" || true' EXIT
    printf "%s\n" "SELECT 'held' FROM pg_advisory_lock(6749151842021806167);" >&"$input"
    IFS= read -r -t 25 ready <&"$output"
    test "$ready" = held

    failure=$(timeout 8s "${compose[@]}" exec -T -e POSTGRES_DB=rust_legacy -e DB_LOCK_TIMEOUT_MS=200 \
        backend galaris-backend dbadmin synchronize --mode test </dev/null 2>&1) || status=$?
    if [[ "$status" != 1 || "$failure" != *'SQLSTATE 55P03'* ]]; then
        printf 'Rust DbAdmin did not respect the lock held by a concurrent session (status %s): %s\n' "$status" "$failure" >&2
        return 1
    fi
    test "$(database -d rust_legacy -c 'SELECT count(*) FROM public.dbadmin_runs')" = "$before"
    printf '%s\n' '\q' >&"$input"
    wait "$holder_pid"
    trap - EXIT
    echo 'Rust DbAdmin respected the PostgreSQL session lock and its PostgreSQL lock timeout.'
)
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
    test "$(database -d rust_legacy -c "SELECT value FROM public.params WHERE name='PLATFORM_SMTP_PASSWORD'")" = "$legacy_smtp_ciphertext"
    test "$(database -d rust_legacy -c "SELECT value FROM public.params WHERE name='SYNTHETIC_HISTORICAL_MARKER'")" = retained
}
assert_rust_reads_legacy_secret() (
    legacy_http_container="${project}-legacy-params"
    "${compose[@]}" run --detach --no-deps --name "$legacy_http_container" \
        -e POSTGRES_DB=rust_legacy backend >/dev/null
    trap 'docker rm --force --volumes "$legacy_http_container" >/dev/null' EXIT
    for ((attempt=0; attempt<20; attempt++)); do
        if docker exec "$legacy_http_container" curl -fsS --max-time 2 http://127.0.0.1:8000/api/health/ready >/dev/null 2>&1; then
            break
        fi
        sleep 1
    done
    legacy_params=$(docker exec "$legacy_http_container" curl -fsS --max-time 5 \
        -H 'Authorization: Bearer ut_legacy_params_fixture' http://127.0.0.1:8000/api/params)
    [[ "$legacy_params" != *'synthetic-signing-key-for-interop-tests-01'* && "$legacy_params" != *'AUTH_SECRET_KEY'* &&
        "$legacy_params" != *"$legacy_smtp_ciphertext"* && "$legacy_params" != *"$legacy_key"* ]]
    jq -e '[.params[] | select(.name == "PLATFORM_SMTP_PASSWORD")] |
        length == 1 and .[0].value == null and .[0].secret == true and .[0].configured == true' \
        <<<"$legacy_params" >/dev/null
)
assert_conversation_policy_schema() {
    if [[ "$legacy_conversation_flag" == t ]]; then
        test "$(database -d rust_legacy -c "SELECT to_regclass('public.tools') IS NULL
            AND EXISTS (SELECT FROM pg_catalog.pg_attribute WHERE attrelid='public.services'::regclass
                AND attname='conversation_tools' AND atttypid='jsonb'::regtype AND attnotnull AND NOT attisdropped)
            AND NOT EXISTS (SELECT FROM pg_catalog.pg_attribute WHERE attrelid='public.services'::regclass
                AND attname='conversation_enabled' AND NOT attisdropped)")" = t
    fi
}
work_attempt_state() {
    database -d rust_legacy -v work_table="$1" -v attempts="${2}_attempts" \
        -v work_fk="${2}_id" -v source="source_${2}_id" -v continuation="$legacy_continuation_id" <<'SQL'
SELECT json_build_array(parent.id, child.id, child.revision, child.status::text, child.cost,
                        child.attempt_count, child.lease_token, child.lease_owner, child.lease_expires_at,
                        attempt.id, attempt.attempt_number, attempt.phase, attempt.status, attempt.worker_id,
                        attempt.lease_token, attempt.started_at, attempt.cost, attempt.data)
FROM public.:"work_table" child
JOIN public.:"work_table" parent ON parent.id=child.:"source"
JOIN public.:"attempts" attempt ON attempt.:"work_fk"=child.id
WHERE child.id=:'continuation';
SQL
}
work_setting() {
    database -d rust_legacy -v name="$1" <<'SQL'
SELECT value FROM public.params WHERE name=:'name';
SQL
}
assert_source_work() {
    test "$(work_setting "$legacy_work_param")" = 17
    test "$(work_attempt_state "$legacy_work_table" "$legacy_work_family")" = "$legacy_attempt_state"
}
assert_work_migrated() {
    test "$(database -d rust_legacy -c "SELECT status,data->>'source_work_id',data->>'uri'
        FROM public.work WHERE id='$legacy_work_id'")" = "SUCCESS|$legacy_work_id|galaris://work/$legacy_work_id"
    test "$(database -d rust_legacy -c "SELECT to_regclass('public.tasks') IS NULL
        AND to_regclass('public.task_attempts') IS NULL")" = t
    test "$(work_setting WORK_SCHEDULER_MAX_CONCURRENCY)" = 17
    test "$(work_attempt_state work work)" = "$legacy_attempt_state"
}

legacy_identity=$(legacy_assignment)
legacy_key=$(legacy_signing_key)
legacy_attempt_state=$(work_attempt_state "$legacy_work_table" "$legacy_work_family")
test -n "$legacy_identity"
test -n "$legacy_key"
test -n "$legacy_attempt_state"
assert_source_work
assert_shared_dbadmin_lock
if [[ "$legacy_conversation_flag" == t ]]; then
    legacy_schema=$(legacy_dbadmin ddl export public)
    legacy_preview=$(legacy_rust --dry-run)
    [[ "$legacy_preview" == *'"verdict":"converged"'* && "$legacy_preview" == *'"schema_changed":true'* &&
       "$legacy_preview" == *'"schema_projections":['*'"app.services.rename_domain"'* && "$legacy_preview" != *'"actions":'* ]]
    test "$(legacy_dbadmin ddl export public)" = "$legacy_schema"
    assert_legacy_state
    assert_source_work
fi
if ! initial=$(legacy_rust); then
    printf 'Rust DbAdmin could not converge from the populated fixture.\n%s\n' "$initial" >&2
    assert_legacy_state
    assert_source_work
    exit 1
fi
[[ "$initial" == *'"verdict":"converged"'* ]]
assert_legacy_state
assert_conversation_policy_schema
assert_work_migrated
assert_chat_migrated
if [[ "$legacy_chat_present" == t ]]; then
    [[ "$initial" == *"$chat_transfer_action,\"status\":\"applied\""* ]]
fi
chat_state=$(chat_migrated_state)
converged_schema=$(legacy_dbadmin ddl export public)
repeat=$(legacy_rust)
[[ "$repeat" == *'"verdict":"converged"'* && "$repeat" == *'"schema_changed":false'* ]]
test "$(legacy_dbadmin ddl export public)" = "$converged_schema"
assert_legacy_state
assert_conversation_policy_schema
assert_work_migrated
assert_chat_migrated
[[ "$repeat" != *"$chat_transfer_action,\"status\":\"applied\""* ]]
test "$(chat_migrated_state)" = "$chat_state"
assert_rust_reads_legacy_secret
echo "Rust DbAdmin migrated the populated fixture and preserved access, configuration, signing key, encrypted SMTP credentials, Work and its pending attempt."
