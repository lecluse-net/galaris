# Run inside the DbAdmin PostgreSQL test harness with its database and dbadmin helpers.

test_sequence_next() {
    local reservations failed
    database <<'SQL' >/dev/null
CREATE SCHEMA "DbAdmin seq fixture";
CREATE SEQUENCE "DbAdmin seq fixture"."Ticket ""legacy"""
    AS bigint INCREMENT BY -2 MINVALUE 1 MAXVALUE 9223372036854775807 START WITH 9007199254740995;
CREATE TABLE "DbAdmin seq fixture".not_a_sequence (value int);
CREATE ROLE dbadmin_sequence_fixture_reader LOGIN PASSWORD 'synthetic-sequence-fixture';
GRANT USAGE ON SCHEMA "DbAdmin seq fixture" TO dbadmin_sequence_fixture_reader;
GRANT SELECT ON SEQUENCE "DbAdmin seq fixture"."Ticket ""legacy""" TO dbadmin_sequence_fixture_reader;
SQL

    if failed=$("${compose[@]}" exec -T -e POSTGRES_USER=dbadmin_sequence_fixture_reader \
        -e POSTGRES_PASSWORD=synthetic-sequence-fixture backend galaris-backend \
        dbadmin sequence next 'DbAdmin seq fixture' 'Ticket "legacy"' 2>&1); then
        echo 'SELECT alone unexpectedly permitted reserving a sequence value.' >&2
        return 1
    fi
    [[ "$failed" == *'SQLSTATE 42501'* ]]
    test "$(database -c 'SELECT is_called FROM "DbAdmin seq fixture"."Ticket ""legacy"""')" = f

    database -c 'GRANT USAGE ON SEQUENCE "DbAdmin seq fixture"."Ticket ""legacy""" TO dbadmin_sequence_fixture_reader' >/dev/null
    test "$("${compose[@]}" exec -T -e POSTGRES_USER=dbadmin_sequence_fixture_reader \
        -e POSTGRES_PASSWORD=synthetic-sequence-fixture backend galaris-backend \
        dbadmin sequence next 'DbAdmin seq fixture' 'Ticket "legacy"')" = 9007199254740995

    reservations=$(
        dbadmin sequence next 'DbAdmin seq fixture' 'Ticket "legacy"' &
        first=$!
        dbadmin sequence next 'DbAdmin seq fixture' 'Ticket "legacy"' &
        second=$!
        wait "$first"
        wait "$second"
    )
    test "$(sort -n <<<"$reservations")" = $'9007199254740991\n9007199254740993'

    if failed=$(dbadmin sequence next 'DbAdmin seq fixture' not_a_sequence 2>&1); then
        echo 'DbAdmin unexpectedly accepted a table as a sequence.' >&2
        return 1
    fi
    [[ "$failed" == *'SQLSTATE 42809'* ]]
    if failed=$(dbadmin sequence next 'DbAdmin seq fixture' missing 2>&1); then
        echo 'DbAdmin unexpectedly accepted a missing sequence.' >&2
        return 1
    fi
    [[ "$failed" == *'SQLSTATE 42P01'* ]]

    database <<'SQL' >/dev/null
DROP SCHEMA "DbAdmin seq fixture" CASCADE;
DROP ROLE dbadmin_sequence_fixture_reader;
SQL
    echo 'PostgreSQL sequence allocation passed concurrent reservations, quoting, bigint and native privileges.'
}

test_sequence_next
unset -f test_sequence_next
