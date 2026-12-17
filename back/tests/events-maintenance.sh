# Run against copies of the disposable event database only.
upgrade_events() {
    local sync iteration
    database -q -c 'CREATE DATABASE rust_events_upgrade'
    "${compose[@]}" exec -T postgres pg_dump --no-owner --no-acl -U rust_test \
        --exclude-table='public.dream_event_*' rust_events | database -d rust_events_upgrade -q >/dev/null
    database -d rust_events_upgrade -q -c "INSERT INTO dream_receipts(id,mechanism_key,subject_kind,subject_id,status,attempts)
        VALUES(gen_random_uuid(),'synthetic.history','fixture','before-events','success',2)"
    for iteration in true false; do
        sync=$("${compose[@]}" run --rm --no-deps -T -e POSTGRES_DB=rust_events_upgrade backend dbadmin synchronize --mode test)
        [[ "$sync" == *'"verdict":"converged"'*'"schema_changed":'"$iteration"* ]]
        [[ "$(database -d rust_events_upgrade -c "SELECT attempts FROM dream_receipts
            WHERE mechanism_key='synthetic.history' AND status='success'
            AND NOT EXISTS (SELECT FROM dream_event_occurrences)
            AND NOT EXISTS (SELECT FROM dream_event_deliveries)")" == 2 ]]
    done
    echo "Verified upgrade and repeat synchronization without replaying prior receipts."
    # Recreate the previous event schema in this disposable copy. Historical
    # attempts cannot tell us which leases expired or identify a source receipt.
    database -d rust_events_upgrade -q <<'SQL'
ALTER TABLE dream_event_deliveries DROP COLUMN lease_expirations;
ALTER TABLE dream_event_occurrences DROP COLUMN dream_receipt_id;
INSERT INTO dream_event_rulesets(id,rules) VALUES(1,'[]');
WITH previous AS (
    INSERT INTO dream_event_occurrences(id,event_type,source,ruleset_id)
    VALUES(gen_random_uuid(),'dream.run.claimed','dream',1) RETURNING id
)
INSERT INTO dream_event_deliveries(id,occurrence_id,rule_key,action,priority,status,attempts,reason)
SELECT gen_random_uuid(),id,'old.'||state,'refresh_dream',2,state,attempts,reason
FROM previous CROSS JOIN (VALUES ('success',2,NULL), ('error',1,'action_failed')) AS d(state,attempts,reason);
SQL
    for iteration in true false; do
        sync=$("${compose[@]}" run --rm --no-deps -T -e POSTGRES_DB=rust_events_upgrade backend dbadmin synchronize --mode test)
        [[ "$sync" == *'"verdict":"converged"'*'"schema_changed":'"$iteration"* ]]
        [[ "$(database -d rust_events_upgrade -c "SELECT array_agg(status||':'||attempts||':'||lease_expirations ORDER BY status)
            FROM dream_event_deliveries d JOIN dream_event_occurrences e ON e.id=d.occurrence_id
            WHERE e.dream_receipt_id IS NULL GROUP BY e.id")" == '{error:1:0,success:2:0}' ]]
    done
    echo "Verified upgrade of retained deliveries without fabricating past expirations or links."
}
restore_db() {
    database -d rust_events_restore "$@"
}
maintenance() {
    local state batch start tick
    "${compose[@]}" stop backend
    database -q -c 'CREATE DATABASE rust_events_restore'
    "${compose[@]}" exec -T postgres pg_dump --no-owner --no-acl -U rust_test rust_events |
        restore_db -q >/dev/null
    state=$(restore_db -c "SELECT array_agg(d.status ORDER BY d.rule_key)
        FROM dream_event_deliveries d JOIN dream_event_occurrences e ON e.id=d.occurrence_id
        JOIN dream_event_rulesets r ON r.id=e.ruleset_id
        WHERE d.rule_key LIKE 'admin.%' AND r.id < (SELECT max(id) FROM dream_event_rulesets)
        GROUP BY e.id")
    [[ "$state" == '{pending,error}' ]]
    if [[ "$events_admin_only" == true ]]; then
        # A separate receipt retention policy must not remove delivery history.
        [[ "$(restore_db -q -c "DELETE FROM dream_receipts WHERE subject_id='document:synthetic-source' RETURNING status")" == success ]]
        [[ "$(restore_db -c "SELECT d.status FROM dream_event_deliveries d
            JOIN dream_event_occurrences e ON e.id=d.occurrence_id
            WHERE d.rule_key='sample.other.32' AND e.dream_receipt_id IS NULL")" == success ]]
        echo "Verified delivery retention after removing a restored source receipt."
    fi
    restore_db -q <<'SQL'
-- Reinstall the compatible policy. Keep the original revision on the deliveries.
INSERT INTO dream_event_rulesets(id,rules)
SELECT (SELECT max(id)+1 FROM dream_event_rulesets),r.rules
FROM dream_event_deliveries d JOIN dream_event_occurrences e ON e.id=d.occurrence_id
JOIN dream_event_rulesets r ON r.id=e.ruleset_id WHERE d.rule_key='admin.failed';
UPDATE params SET value='true' WHERE name='DREAM_ENABLED';
SQL
    "${compose[@]}" -f - up --no-deps --no-build --detach --wait --wait-timeout 60 backend <<'YAML'
services:
    backend:
        environment:
            GALARIS_FILE_ROOT: /run/galaris-file-fixtures
            POSTGRES_DB: rust_events_restore
YAML
    for (( tick=0; tick<30; tick++ )); do
        state=$(restore_db -c "SELECT array_agg(status||':'||attempts ORDER BY rule_key)
            FROM dream_event_deliveries WHERE rule_key LIKE 'admin.%'")
        [[ "$state" == '{success:2,error:1}' ]] && break
        sleep 1
    done
    [[ "$state" == '{success:2,error:1}' ]]
    state=$(restore_db -c "SELECT rule_key,status,attempts,reason,lease_expirations
        FROM dream_event_deliveries WHERE rule_key LIKE 'admin.%' ORDER BY rule_key")
    printf 'Recovered deliveries\n%s\n' "$state"
    [[ "$state" == $'admin.failed|success|2||1\nadmin.sibling|error|1|action_failed|0' ]]
    probe diagnostics restored
    echo "Restored pinned rules and resumed only the selected branch."
    restore_db -q <<'SQL'
-- The successful sibling of the failed delivery must survive even when old.
UPDATE dream_event_deliveries SET updated_at=now()-interval '31 days' WHERE rule_key='admin.failed';
WITH old AS (
    INSERT INTO dream_event_occurrences(id,event_type,source,ruleset_id)
    SELECT gen_random_uuid(),'share.granted','project',(SELECT min(id) FROM dream_event_rulesets)
    FROM generate_series(1,501) RETURNING id
)
INSERT INTO dream_event_deliveries(id,occurrence_id,rule_key,action,priority,status,updated_at)
SELECT gen_random_uuid(),id,'maintenance.expired','refresh_dream',2,'success',now()-interval '31 days' FROM old;
SQL
    start=$(date +%s%3N)
    for batch in 500 1 0; do
        [[ "$(restore_db -v retention_days=30 <back/app/dream/events/prune.sql)" == "$batch" ]]
    done
    [[ "$(restore_db -c "SELECT count(*) FROM dream_event_deliveries WHERE rule_key LIKE 'admin.%'")" == 2 ]]
    [[ "$(restore_db -c 'SELECT count(*) FROM dream_event_occurrences e WHERE NOT EXISTS
        (SELECT FROM dream_event_deliveries d WHERE d.occurrence_id=e.id)')" -ge 501 ]]
    echo "Pruned 501 expired receipts in batches of 500 and 1, including verification in $(($(date +%s%3N)-start)) ms. Retained sibling and deduplication keys."
}
