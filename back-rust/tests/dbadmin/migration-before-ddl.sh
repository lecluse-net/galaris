# Run inside the DbAdmin PostgreSQL test harness.

test_before_ddl_replanning() {
    local original target hooks rejected blocked rehearse applied preview repeat old_identity

    database <<'SQL' >/dev/null
CREATE SCHEMA protocol_before_migration;
CREATE TABLE protocol_before_migration.jobs(id integer PRIMARY KEY, label text NOT NULL, flag boolean DEFAULT false);
CREATE INDEX jobs_label ON protocol_before_migration.jobs(label);
CREATE TABLE protocol_before_migration.audit(message text PRIMARY KEY);
CREATE SEQUENCE protocol_before_migration.veto_probe;
CREATE SEQUENCE protocol_before_migration.event_probe;
INSERT INTO protocol_before_migration.jobs VALUES (1,'retained',false);
SQL
    original=$(dbadmin ddl export protocol_before_migration)
    database -c 'ALTER TABLE protocol_before_migration.jobs RENAME COLUMN label TO legacy;
        ALTER TABLE protocol_before_migration.jobs DROP COLUMN flag' >/dev/null
    old_identity=$(database -c "SELECT attrelid,attnum,'protocol_before_migration.jobs_label'::regclass::oid FROM pg_attribute
        WHERE attrelid='protocol_before_migration.jobs'::regclass AND attname='legacy'")
    test -n "$old_identity"
    hooks=$(cat <<'JSON'
[
  {"schema":"protocol_before_migration","name":"preserve-legacy-label",
   "when":{"change":"add-column","table":"jobs","column":"label"},
   "before":["ALTER TABLE jobs RENAME COLUMN legacy TO label"],
   "after":["INSERT INTO audit SELECT label || ':' || flag::text FROM jobs"]}
]
JSON
)
    target="${original%\}}, \"migrations\": $hooks}"

    preview=$(dbadmin migration inspect preserve-legacy-label - <<<"$target")
    [[ "$preview" == *'"applicable": true'* && "$preview" == *'"provisional_schema": true'* &&
        "$preview" == *'"provisional_blockers"'*'protocol_before_migration.legacy'* ]]
    test "$(database -c 'SELECT legacy FROM protocol_before_migration.jobs')" = retained
    test "$(database -c 'SELECT count(*) FROM protocol_before_migration.audit')" = 0

    blocked="${target/\"ALTER TABLE jobs RENAME/\"SELECT nextval('protocol_before_migration.veto_probe')\",\"ALTER TABLE jobs RENAME}"
    blocked="${blocked%\}}, \"listeners\":[{\"name\":\"stop-flag\",\"selector\":{\"sender\":\"column\",\"schema\":\"protocol_before_migration\",\"object\":\"flag\",\"action\":\"create\"},\"effect\":\"no-exec\"}]}"
    if rejected=$(dbadmin ddl apply - <<<"$blocked" 2>&1); then
        echo 'DbAdmin unexpectedly accepted a structural veto before a migration.' >&2
        return 1
    fi
    [[ "$rejected" == *'stop-flag'*'protocol_before_migration.flag'* ]]
    test "$(database -c 'SELECT last_value,is_called FROM protocol_before_migration.veto_probe')" = '1|f'
    test "$(database -c 'SELECT legacy FROM protocol_before_migration.jobs')" = retained

    blocked="${target/RENAME COLUMN legacy TO label\"/RENAME COLUMN legacy TO label\",\"ALTER TABLE jobs ADD COLUMN unexpected text\"}"
    if rejected=$(dbadmin ddl apply - <<<"$blocked" 2>&1); then
        echo 'DbAdmin unexpectedly applied a release with a schema mismatch left by a before hook.' >&2
        return 1
    fi
    [[ "$rejected" == *'Removal needs explicit authorization: protocol_before_migration.unexpected'* ]]
    test "$(database -c 'SELECT legacy FROM protocol_before_migration.jobs')" = retained
    test "$(database -c "SELECT count(*) FROM pg_attribute WHERE attrelid='protocol_before_migration.jobs'::regclass
        AND attname IN ('label','flag','unexpected') AND NOT attisdropped")" = 0

    database <<'SQL' >/dev/null
CREATE SCHEMA protocol_before_migration_aux;
CREATE FUNCTION protocol_before_migration_aux.count_alter() RETURNS event_trigger LANGUAGE plpgsql AS $$
BEGIN
    PERFORM nextval('protocol_before_migration.event_probe');
END;
$$;
CREATE EVENT TRIGGER protocol_before_migration_alter ON ddl_command_end WHEN TAG IN ('ALTER TABLE')
EXECUTE FUNCTION protocol_before_migration_aux.count_alter();
SQL
    rehearse=$(dbadmin migration rehearse preserve-legacy-label - <<<"$target")
    [[ "$rehearse" == *'"rehearsed": true'* && "$rehearse" == *'ADD COLUMN'*'flag'* ]]
    test "$(database -c 'SELECT legacy FROM protocol_before_migration.jobs')" = retained
    test "$(database -c 'SELECT count(*) FROM protocol_before_migration.audit')" = 0
    test "$(database -c 'SELECT last_value,is_called FROM protocol_before_migration.event_probe')" = '1|f'

    applied=$(dbadmin ddl apply - <<<"$target")
    [[ "$applied" == *'RENAME COLUMN legacy TO label'* && "$applied" != *'provisional_schema'* ]]
    test "$(database -c 'SELECT label,flag FROM protocol_before_migration.jobs')" = 'retained|f'
    test "$(database -c 'SELECT message FROM protocol_before_migration.audit')" = 'retained:false'
    test "$(database -c "SELECT attrelid,attnum,'protocol_before_migration.jobs_label'::regclass::oid FROM pg_attribute
        WHERE attrelid='protocol_before_migration.jobs'::regclass AND attname='label'")" = "$old_identity"
    test "$(database -c 'SELECT last_value,is_called FROM protocol_before_migration.event_probe')" = '2|t'
    database -c 'DROP EVENT TRIGGER protocol_before_migration_alter;
        DROP SCHEMA protocol_before_migration_aux CASCADE' >/dev/null 2>&1

    repeat=$(dbadmin ddl apply - <<<"$target")
    [[ "$repeat" == *'"steps": []'* && "$repeat" != *'provisional_schema'* ]]
    test "$(database -c 'SELECT count(*) FROM protocol_before_migration.audit')" = 1
    database -c 'DROP SCHEMA protocol_before_migration CASCADE' >/dev/null 2>&1
    echo 'PostgreSQL before hooks replan the changed catalogue and preserve dependencies, vetoes and rollback.'
}

test_before_ddl_replanning
unset -f test_before_ddl_replanning

test_manual_migration_phase() {
    local original desired target output error vetoed failing
    local schema=protocol_manual_migration

    database <<'SQL' >/dev/null
CREATE SCHEMA protocol_manual_migration;
CREATE TABLE protocol_manual_migration.jobs(id integer PRIMARY KEY, label integer NOT NULL);
CREATE TABLE protocol_manual_migration.audit(marker text PRIMARY KEY);
CREATE SEQUENCE protocol_manual_migration.rewrite_probe;
INSERT INTO protocol_manual_migration.jobs VALUES (1, 13);
SQL
    database -c "ALTER TABLE $schema.jobs ADD COLUMN requested boolean" >/dev/null
    desired=$(dbadmin ddl export "$schema")
    database -c "ALTER TABLE $schema.jobs DROP COLUMN requested" >/dev/null

    target=$(cat <<JSON
${desired%\}},
  "datasets":[{"schema":"$schema","table":"jobs","key":["id"],"rows":[{"id":2,"label":30}]}],
  "listeners":[{"name":"record-solo","effect":"record","selector":{"sender":"migration","object":"isolated"}}],
  "migrations":[
    {"name":"isolated","schema":"$schema","when":{"change":"remove-table","table":"unknown"},
     "snapshots":[{"table":"jobs","name":"jobs"}],
     "before":["DO \$\$ BEGIN IF NOT EXISTS (SELECT FROM pg_temp.jobs WHERE id=1) THEN RAISE EXCEPTION 'missing original snapshot'; END IF; DELETE FROM jobs WHERE id=1; END; \$\$"],
     "after":["ALTER TABLE jobs ALTER COLUMN label TYPE text USING label::text",
              "INSERT INTO audit VALUES ('once')",
              "DO \$\$ BEGIN IF (SELECT count(*) FROM jobs WHERE label='13') <> 1 OR (SELECT count(*) FROM pg_temp.jobs WHERE label=13) <> 1 OR EXISTS (SELECT FROM pg_attribute WHERE attrelid='jobs'::regclass AND attname='requested' AND NOT attisdropped) THEN RAISE EXCEPTION 'phase saw another phase or the target DDL'; END IF; END; \$\$"],
     "after_dataset_when":"SELECT 1 / 0 = 0",
     "after_dataset":["INSERT INTO audit SELECT 'current' FROM jobs WHERE id=1 AND label=13"]},
    {"name":"isolated-secondary","schema":"$schema","when":{"change":"add-column","table":"jobs","column":"requested"},
     "before":["SELECT 1 / 0"]}
  ]}
JSON
)

    database <<'SQL' >/dev/null
CREATE FUNCTION protocol_manual_migration.observe_rewrite() RETURNS event_trigger LANGUAGE plpgsql AS $$
BEGIN
    PERFORM nextval('protocol_manual_migration.rewrite_probe');
END;
$$;
CREATE EVENT TRIGGER protocol_manual_migration_rewrite ON table_rewrite
EXECUTE FUNCTION protocol_manual_migration.observe_rewrite();
CREATE ROLE protocol_manual_migration_restricted LOGIN PASSWORD 'phase-probe-local-only';
GRANT USAGE ON SCHEMA protocol_manual_migration TO protocol_manual_migration_restricted;
SQL
    original=$(dbadmin ddl export "$schema")
    output=$(dbadmin migration test isolated utile - <<<"$target")
    [[ "$output" == *'"migration": "isolated"'*'"phase": "utile"'*'"applicable": false'* &&
        "$output" != *'"executed_statements"'* ]]
    output=$(dbadmin migration test secondary utile - <<<"$target")
    [[ "$output" == *'"migration": "isolated-secondary"'*'"applicable": true'* ]]
    if error=$(dbadmin migration test late utile - <<<"$target" 2>&1); then
        echo 'DbAdmin unexpectedly accepted an ambiguous partial migration name.' >&2
        return 1
    fi
    [[ "$error" == *'Ambiguous DDL migration late'* ]]
    if error=$(dbadmin migration test missing before - <<<"$target" 2>&1); then
        echo 'DbAdmin unexpectedly accepted an unknown migration name.' >&2
        return 1
    fi
    [[ "$error" == *'Unknown DDL migration missing'* ]]
    if error=$(dbadmin migration test secondary after - <<<"$target" 2>&1); then
        echo 'DbAdmin unexpectedly accepted a migration with no hooks in the requested phase.' >&2
        return 1
    fi
    [[ "$error" == *'Migration isolated-secondary has no after hooks'* ]]

    if error=$("${compose[@]}" exec -T backend env POSTGRES_USER=protocol_manual_migration_restricted \
        POSTGRES_PASSWORD=phase-probe-local-only galaris-backend dbadmin migration test isolated after - \
        <<<"$target" 2>&1); then
        echo 'DbAdmin unexpectedly tested a phase without permission to suppress the table rewrite event trigger.' >&2
        return 1
    fi
    [[ "$error" == *'protocol_manual_migration_rewrite'*'requires SET on event_triggers'* ]]

    output=$(dbadmin migration test isolated before - <<<"$target")
    [[ "$output" == *'"executed_statements": 1'*'"rolled_back": true'*'record-solo'* ]]
    output=$(dbadmin migration test isolated after - <<<"$target")
    [[ "$output" == *'"phase": "after"'*'"executed_statements": 3'*'"rolled_back": true'*'record-solo'* ]]
    output=$(dbadmin migration test isolated after-dataset - <<<"$target")
    [[ "$output" == *'"phase": "after-dataset"'*'"executed_statements": 1'*'"rolled_back": true'* ]]
    vetoed="${target/\"effect\":\"record\"/\"effect\":\"no-exec\"}"
    if error=$(dbadmin migration test isolated after - <<<"$vetoed" 2>&1); then
        echo 'DbAdmin unexpectedly accepted a listener veto on an isolated migration phase.' >&2
        return 1
    fi
    [[ "$error" == *'DDL listener record-solo stopped Execute on protocol_manual_migration.isolated'* ]]
    failing="${target/INSERT INTO audit VALUES (\'once\')/SELECT 1 \/ 0}"
    if error=$(dbadmin migration test isolated after - <<<"$failing" 2>&1); then
        echo 'DbAdmin unexpectedly accepted a failing manual migration hook.' >&2
        return 1
    fi
    [[ "$error" == *'protocol_manual_migration.isolated after hook 2 failed'*'SQLSTATE 22012'* ]]

    test "$(database -c "SELECT id,label FROM $schema.jobs")" = '1|13'
    test "$(database -c "SELECT count(*) FROM $schema.audit")" = 0
    test "$(dbadmin ddl export "$schema")" = "$original"
    test "$(database -c "SELECT last_value,is_called FROM $schema.rewrite_probe")" = '1|f'
    database -c "ALTER TABLE $schema.jobs ALTER COLUMN label TYPE text USING label::text" >/dev/null
    test "$(database -c "SELECT last_value,is_called FROM $schema.rewrite_probe")" = '1|t'

    database -c "DROP EVENT TRIGGER protocol_manual_migration_rewrite; DROP SCHEMA $schema CASCADE;
        DROP ROLE protocol_manual_migration_restricted" >/dev/null 2>&1
    echo 'PostgreSQL manual migration phases force one selected phase and roll it back with snapshots and event trigger protection.'
}

test_manual_migration_phase
unset -f test_manual_migration_phase
