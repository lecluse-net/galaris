# Run inside the DbAdmin PostgreSQL test harness with its database and compose helpers.

test_ddl_sequence_repair() {
    local original desired target vetoed rehearsal rejected applied repeat preview invalid
    local manifest=/dataset-generated/ddl-sequence-repair-manifest.json
    local selected='SELECT last_value,is_called FROM protocol_ddl_sequence_repair.records_id_seq'
    local excluded='SELECT last_value,is_called FROM protocol_ddl_sequence_repair.excluded_id_seq'
    local probe='SELECT last_value,is_called FROM protocol_ddl_sequence_probe.restarts'

    database <<'SQL' >/dev/null
CREATE SCHEMA protocol_ddl_sequence_repair;
CREATE TABLE protocol_ddl_sequence_repair.records (id serial PRIMARY KEY, label text NOT NULL, verified boolean NOT NULL DEFAULT false);
CREATE TABLE protocol_ddl_sequence_repair.excluded (id serial PRIMARY KEY);
INSERT INTO protocol_ddl_sequence_repair.records (id,label) VALUES (41,'old');
INSERT INTO protocol_ddl_sequence_repair.excluded (id) VALUES (81);
SQL
    original=$(dbadmin ddl export protocol_ddl_sequence_repair)
    [[ "$(dbadmin ddl apply - <<<"$original")" != *'repaired_sequences'* ]]
    test "$(database -c "$selected")" = '1|f'
    test "$(database -c "$excluded")" = '1|f'

    database -c 'ALTER TABLE protocol_ddl_sequence_repair.records ADD COLUMN ready boolean' >/dev/null
    desired=$(dbadmin ddl export protocol_ddl_sequence_repair)
    database -c 'ALTER TABLE protocol_ddl_sequence_repair.records DROP COLUMN ready' >/dev/null
    target="${desired%\}}, \"repair_sequences\": true,
      \"filters\": {\"explicit\":true,\"table\":[\"records\"],\"sequence\":[\"records_id_seq\"]},
      \"listeners\": [{\"name\":\"record-restart\",\"effect\":\"record\",
        \"selector\":{\"sender\":\"sequence\",\"action\":\"alter\",\"schema\":\"protocol_ddl_sequence_repair\",
          \"object\":\"records_id_seq\",\"parent\":\"records\"}},
        {\"name\":\"record-post-merge\",\"effect\":\"record\",
          \"selector\":{\"sender\":\"migration\",\"object\":\"verify-data\"}},
        {\"name\":\"veto-skipped\",\"effect\":\"no-exec\",
          \"selector\":{\"sender\":\"migration\",\"object\":\"skip-after-data\"}}],
      \"migrations\": [{\"schema\":\"protocol_ddl_sequence_repair\",\"name\":\"prepare-data\",
        \"when\":{\"change\":\"add-column\",\"table\":\"records\",\"column\":\"ready\"},
        \"before\":[\"DO \$\$ BEGIN IF NOT EXISTS(SELECT FROM records WHERE id=41 AND label='old') THEN RAISE EXCEPTION 'before needs the initial row'; END IF; UPDATE records SET label='prepared' WHERE id=41; END; \$\$\"]},
        {\"schema\":\"protocol_ddl_sequence_repair\",\"name\":\"verify-data\",
         \"when\":{\"change\":\"add-column\",\"table\":\"records\",\"column\":\"ready\"},
         \"after_dataset_when\":\"SELECT EXISTS(SELECT FROM records WHERE id=41 AND label='counter=42' AND ready AND NOT verified)\",
         \"after_dataset\":[\"UPDATE records SET verified=true WHERE id=41\",\"DO \$\$ BEGIN IF NOT EXISTS (SELECT FROM records WHERE id=41 AND verified) THEN RAISE EXCEPTION 'first after hook must have run'; END IF; PERFORM 1; END; \$\$\"]},
        {\"schema\":\"protocol_ddl_sequence_repair\",\"name\":\"skip-after-data\",
         \"when\":{\"change\":\"add-column\",\"table\":\"records\",\"column\":\"ready\"},
         \"after_dataset_when\":\"SELECT EXISTS(SELECT FROM records WHERE id=41 AND label='prepared')\",
         \"after_dataset\":[\"SELECT 1 / 0\"]}]}"
    vetoed="${target/\"effect\":\"record\"/\"effect\":\"no-exec\"}"
    vetoed="${vetoed/record-restart/veto-restart}"

    "${compose[@]}" exec -T backend sh -ec 'cat > /dataset-generated/ddl-sequence-repair-manifest.json' <<'JSON'
{
  "sources": [{"kind":"query","tables":{"protocol_ddl_sequence_repair":{"records":
    "SELECT jsonb_build_array(jsonb_build_object('id',41,'label','counter=' || last_value,'ready',true)) FROM protocol_ddl_sequence_repair.records_id_seq WHERE $1::text='update' AND EXISTS (SELECT FROM protocol_ddl_sequence_repair.records WHERE id=41 AND label IN ('prepared','counter=42'))"}}}],
  "tables": [{"dataset":{"schema":"protocol_ddl_sequence_repair","table":"records"}}]
}
JSON
    preview=$(dbadmin ddl diff - --datasets update "$manifest" <<<"$target")
    [[ "$preview" == *'"after_dataset_when"'* && "$preview" != *'repaired_sequences'* &&
        "$preview" != *'after_dataset_decisions'* && "$preview" != *'veto-skipped'* ]]
    test "$(database -c "$selected")" = '1|f'

    database <<'SQL' >/dev/null
CREATE SCHEMA protocol_ddl_sequence_probe;
CREATE SEQUENCE protocol_ddl_sequence_probe.restarts;
CREATE FUNCTION protocol_ddl_sequence_probe.record_restart() RETURNS event_trigger LANGUAGE plpgsql AS $$
BEGIN
    IF current_query() LIKE '% RESTART WITH %' THEN
        PERFORM nextval('protocol_ddl_sequence_probe.restarts');
    END IF;
END;
$$;
CREATE EVENT TRIGGER protocol_ddl_sequence_restart ON ddl_command_end WHEN TAG IN ('ALTER SEQUENCE')
EXECUTE FUNCTION protocol_ddl_sequence_probe.record_restart();
SQL
    if rejected=$(dbadmin ddl apply - --datasets update "$manifest" <<<"$vetoed" 2>&1); then
        echo 'DbAdmin unexpectedly accepted a listener veto on a sequence repair.' >&2
        return 1
    fi
    [[ "$rejected" == *'DDL listener veto-restart stopped Alter on protocol_ddl_sequence_repair.records_id_seq'* ]]
    test "$(database -c "$probe")" = '1|f'
    test "$(database -c "$selected")" = '1|f'
    test "$(database -c 'SELECT label FROM protocol_ddl_sequence_repair.records')" = old
    test "$(dbadmin ddl export protocol_ddl_sequence_repair)" = "$original"

    rehearsal=$(dbadmin migration rehearse prepare-data - --datasets update "$manifest" <<<"$target")
    [[ "$rehearsal" == *'"repaired_sequences": ['*'records_id_seq'* && "$rehearsal" == *'"rehearsed": true'* ]]
    test "$(database -c "$selected")" = '1|f'
    test "$(database -c "$excluded")" = '1|f'
    test "$(database -c "$probe")" = '1|f'
    test "$(dbadmin ddl export protocol_ddl_sequence_repair)" = "$original"
    test "$(database -c 'SELECT label FROM protocol_ddl_sequence_repair.records')" = old

    invalid="${target/SELECT EXISTS(SELECT FROM records WHERE id=41 AND label=\'counter=42\' AND ready AND NOT verified)/SELECT NULL::boolean}"
    if rejected=$(dbadmin ddl apply - --datasets update "$manifest" <<<"$invalid" 2>&1); then
        echo 'DbAdmin unexpectedly accepted a null post-dataset migration predicate.' >&2
        return 1
    fi
    [[ "$rejected" == *'verify-data after_dataset_when requires one non-null boolean'* ]]
    test "$(database -c "$selected")" = '1|f'
    test "$(database -c "$probe")" = '1|t'
    test "$(dbadmin ddl export protocol_ddl_sequence_repair)" = "$original"
    test "$(database -c 'SELECT label,verified FROM protocol_ddl_sequence_repair.records')" = 'old|f'

    invalid="${target/\"name\":\"record-post-merge\",\"effect\":\"record\"/\"name\":\"veto-post-merge\",\"effect\":\"no-exec\"}"
    if rejected=$(dbadmin ddl apply - --datasets update "$manifest" <<<"$invalid" 2>&1); then
        echo 'DbAdmin unexpectedly accepted a veto on an applicable post-dataset migration.' >&2
        return 1
    fi
    [[ "$rejected" == *'DDL listener veto-post-merge stopped Execute on protocol_ddl_sequence_repair.verify-data'* ]]
    test "$(database -c "$selected")" = '1|f'
    test "$(database -c "$probe")" = '2|t'
    test "$(dbadmin ddl export protocol_ddl_sequence_repair)" = "$original"
    test "$(database -c 'SELECT label,verified FROM protocol_ddl_sequence_repair.records')" = 'old|f'

    if rejected=$(dbadmin ddl apply - --datasets update "$manifest" <<<"${target/PERFORM 1/PERFORM 1 \/ 0}" 2>&1); then
        echo 'DbAdmin unexpectedly committed a sequence repair after a failed migration hook.' >&2
        return 1
    fi
    [[ "$rejected" == *'SQLSTATE 22012'* ]]
    test "$(database -c "$selected")" = '1|f'
    test "$(database -c "$excluded")" = '1|f'
    # Native PostgreSQL event triggers detected an actual RESTART here, even
    # though its transactional effect was rolled back by the later error.
    test "$(database -c "$probe")" = '3|t'
    test "$(dbadmin ddl export protocol_ddl_sequence_repair)" = "$original"
    test "$(database -c 'SELECT label FROM protocol_ddl_sequence_repair.records')" = old

    applied=$(dbadmin ddl apply - --datasets update "$manifest" <<<"$target")
    [[ "$applied" == *'"repaired_sequences": ['*'records_id_seq'* && "$applied" != *'excluded_id_seq'* ]]
    [[ "$applied" == *'"sequence_repair_events": ['*'"parent": "records"'*'"sender": "sequence"'*'"action": "alter"'*'record-restart'* ]]
    test "$(database -c "$selected")" = '42|f'
    test "$(database -c "$excluded")" = '1|f'
    [[ "$applied" == *'"after_dataset_decisions": {'*'"skip-after-data": {'*'"applied": false'*'"verify-data": {'*'"applied": true'*'record-post-merge'* ]]
    test "$(database -c "$probe")" = '4|t'
    test "$(database -c 'SELECT id,label,ready,verified FROM protocol_ddl_sequence_repair.records')" = '41|counter=42|t|t'
    repeat=$(dbadmin ddl apply - --datasets update "$manifest" <<<"$vetoed")
    [[ "$repeat" == *'"steps": []'* && "$repeat" == *'"repaired_sequences": []'* &&
        "$repeat" != *'"sequence_repair_events"'* ]]
    test "$(database -c "$selected")" = '42|f'
    test "$(database -c "$excluded")" = '1|f'
    test "$(database -c "$probe")" = '4|t'

    database -c 'DROP EVENT TRIGGER protocol_ddl_sequence_restart;
        DROP SCHEMA protocol_ddl_sequence_probe, protocol_ddl_sequence_repair CASCADE' >/dev/null 2>&1
    "${compose[@]}" exec -T backend rm /dataset-generated/ddl-sequence-repair-manifest.json
    echo 'PostgreSQL manifest sequence repair honors listeners, precedes datasets, respects filters and rolls back with migration failures.'
}

test_ddl_sequence_repair
unset -f test_ddl_sequence_repair
