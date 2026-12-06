# Run inside the DbAdmin PostgreSQL test harness with its database, dbadmin, and compose helpers.

database <<'SQL' >/dev/null
CREATE DATABASE rust_large_object_peer;
CREATE ROLE "LO fixture owner" NOLOGIN;
CREATE ROLE "LO fixture reader" NOLOGIN;
CREATE ROLE "LO fixture delegate" NOLOGIN;
CREATE ROLE "LO fixture writer" NOLOGIN;
CREATE SCHEMA protocol_large_objects;
CREATE TABLE protocol_large_objects.references (id integer PRIMARY KEY, payload oid NOT NULL);
INSERT INTO protocol_large_objects.references VALUES (1,4200000101::oid), (2,4200000102::oid);
SELECT lo_create(4200000101::oid), lo_create(4200000102::oid);
SELECT lo_put(4200000102::oid,0,decode('00ff41','hex'));
SELECT lo_put(4200000102::oid,2147483651,decode('aa00','hex'));
BEGIN;
SELECT lo_open(4200000102::oid,131072) AS descriptor \gset
SELECT lo_truncate64(:descriptor,2147487744);
SELECT lo_close(:descriptor);
COMMIT;
ALTER LARGE OBJECT 4200000102 OWNER TO "LO fixture owner";
COMMENT ON LARGE OBJECT 4200000102 IS 'Binary fixture with a sparse tail';
SET ROLE "LO fixture owner";
GRANT SELECT ON LARGE OBJECT 4200000102 TO "LO fixture reader" WITH GRANT OPTION;
GRANT SELECT, UPDATE ON LARGE OBJECT 4200000102 TO "LO fixture writer";
RESET ROLE;
SET ROLE "LO fixture reader";
GRANT SELECT ON LARGE OBJECT 4200000102 TO "LO fixture delegate";
RESET ROLE;
SQL

large_object_classic=$(dbadmin backup save protocol_large_objects)
large_object_combined=$(dbadmin backup save protocol_large_objects --large-objects)
large_object_only=$(dbadmin backup save --large-objects)
[[ "$large_object_classic" != *'"large_objects"'* ]]
[[ "$large_object_only" == *'"schemas":{}'* && "$large_object_only" == *'"4200000101"'* &&
   "$large_object_only" == *'"4200000102"'* && "$large_object_only" == *'"size":2147487744'* ]]
[[ "$large_object_combined" == *'"large_objects"'* && "$large_object_combined" == *'"payload"'* ]]

large_object_peer_database() {
    database -d rust_large_object_peer "$@"
}
large_object_peer_dbadmin() {
    "${compose[@]}" exec -T -e POSTGRES_DB=rust_large_object_peer backend galaris-backend dbadmin "$@"
}
large_object_peer_restore_filtered() {
    local archive=$1
    shift
    "${compose[@]}" exec -T -e POSTGRES_DB=rust_large_object_peer backend bash -ec '
        archive=$1
        shift
        exec galaris-backend dbadmin backup restore /dev/fd/3 "$@" 3< <(printf "%s" "$archive")
    ' _ "$archive" --filters - "$@" <<<'{"schema":"protocol_large_objects"}'
}
large_object_presence() {
    large_object_peer_database -c "SELECT count(*) FROM pg_largeobject_metadata
        WHERE oid IN (4200000101::oid,4200000102::oid)"
}

large_object_peer_dbadmin backup restore - <<<"$large_object_classic" >/dev/null
test "$(large_object_presence)" = 0
test "$(large_object_peer_database -c 'SELECT payload FROM protocol_large_objects.references ORDER BY id')" = \
    $'4200000101\n4200000102'
large_object_peer_database -c 'DROP SCHEMA protocol_large_objects CASCADE' >/dev/null 2>&1
large_object_peer_restore_filtered "$large_object_combined" >/dev/null
test "$(large_object_presence)" = 0
large_object_peer_database -c 'DROP SCHEMA protocol_large_objects CASCADE' >/dev/null 2>&1

large_object_peer_restore_filtered "$large_object_combined" --large-objects >/dev/null
test "$(large_object_presence)" = 2
test "$(large_object_peer_database -c "SELECT id, payload, encode(lo_get(payload,0,3),'hex')
    FROM protocol_large_objects.references ORDER BY id")" = $'1|4200000101|\n2|4200000102|00ff41'
test "$(large_object_peer_database -c "SELECT encode(lo_get(4200000102::oid,2147483648,5),'hex'),
    lo_lseek64(lo_open(4200000102::oid,262144),0,2)")" = '000000aa00|2147487744'
test "$(large_object_peer_database -c "SELECT count(*),sum(octet_length(data)) FROM pg_largeobject
    WHERE loid=4200000102::oid")" = '3|8'
test "$(large_object_peer_database -c "SELECT pg_get_userbyid(lomowner),obj_description(oid,'pg_largeobject')
    FROM pg_largeobject_metadata WHERE oid=4200000102::oid")" = 'LO fixture owner|Binary fixture with a sparse tail'
test "$(large_object_peer_database -c "SELECT pg_get_userbyid(grantor),pg_get_userbyid(grantee),privilege_type,is_grantable
    FROM pg_largeobject_metadata,LATERAL aclexplode(lomacl)
    WHERE oid=4200000102::oid AND grantee<>lomowner ORDER BY 2,3")" = \
    $'LO fixture reader|LO fixture delegate|SELECT|f\nLO fixture owner|LO fixture reader|SELECT|t\nLO fixture owner|LO fixture writer|SELECT|f\nLO fixture owner|LO fixture writer|UPDATE|f'
test "$(large_object_peer_database -qAt <<'SQL'
SET ROLE "LO fixture delegate";
SELECT encode(lo_get(4200000102::oid,0,3),'hex');
SQL
)" = 00ff41
if large_object_error=$(large_object_peer_database -qAt 2>&1 <<'SQL'
SET ROLE "LO fixture delegate";
SELECT lo_put(4200000102::oid,0,decode('de','hex'));
SQL
); then
    echo 'DbAdmin unexpectedly granted update permission to a reader.' >&2
    exit 1
fi
[[ "$large_object_error" == *'permission denied for large object 4200000102'* ]]
test "$(large_object_peer_database -qAt <<'SQL' | tail -n 1
BEGIN;
SET LOCAL ROLE "LO fixture writer";
SELECT lo_put(4200000102::oid,0,decode('de','hex'));
RESET ROLE;
SELECT encode(lo_get(4200000102::oid,0,3),'hex');
ROLLBACK;
SQL
)" = deff41

large_object_stable=$(large_object_peer_database -c 'SELECT oid,xmin FROM pg_largeobject_metadata
    WHERE oid IN (4200000101::oid,4200000102::oid) ORDER BY oid')
large_object_peer_dbadmin backup restore - <<<"$large_object_only" >/dev/null
test "$(large_object_peer_database -c 'SELECT oid,xmin FROM pg_largeobject_metadata
    WHERE oid IN (4200000101::oid,4200000102::oid) ORDER BY oid')" = "$large_object_stable"

large_object_peer_database <<'SQL' >/dev/null
SELECT lo_unlink(4200000101::oid);
SELECT lo_put(4200000102::oid,0,decode('de','hex'));
SELECT lo_from_bytea(4200000103::oid,decode('5a','hex'));
SQL
if large_object_error=$(large_object_peer_dbadmin backup restore - <<<"$large_object_only" 2>&1); then
    echo 'DbAdmin unexpectedly accepted an OID already occupied by another large object.' >&2
    exit 1
fi
[[ "$large_object_error" == *'4200000102 already exists with different contents or access'* ]]
test "$(large_object_presence)" = 1
test "$(large_object_peer_database -c "SELECT encode(lo_get(4200000102::oid,0,3),'hex'),
    encode(lo_get(4200000103::oid),'hex')")" = 'deff41|5a'

large_object_peer_database -c 'SELECT lo_unlink(4200000102::oid)' >/dev/null
# Keep the ACL roles coherent so this reaches the destination's ownership check.
large_object_missing_owner="${large_object_only//LO fixture owner/missing large object role}"
[[ "$large_object_missing_owner" != "$large_object_only" ]]
if large_object_error=$(large_object_peer_dbadmin backup restore - <<<"$large_object_missing_owner" 2>&1); then
    echo 'DbAdmin unexpectedly restored a large object whose owner is missing.' >&2
    exit 1
fi
[[ "$large_object_error" == *'SQLSTATE 42704'* ]]
test "$(large_object_presence)" = 0
test "$(large_object_peer_database -c "SELECT encode(lo_get(4200000103::oid),'hex')")" = 5a

large_object_invalid_size="${large_object_only/\"size\":2147487744/\"size\":1}"
if large_object_error=$(large_object_peer_dbadmin backup restore - <<<"$large_object_invalid_size" 2>&1); then
    echo 'DbAdmin unexpectedly accepted a chunk extending beyond the archived size.' >&2
    exit 1
fi
[[ "$large_object_error" == *'Invalid PostgreSQL large object 4200000102 in backup'* ]]
test "$(large_object_presence)" = 0

large_object_peer_dbadmin backup restore - <<<"$large_object_only" >/dev/null &
large_object_first_restore=$!
large_object_peer_dbadmin backup restore - <<<"$large_object_only" >/dev/null &
large_object_second_restore=$!
wait "$large_object_first_restore"
wait "$large_object_second_restore"
test "$(large_object_presence)" = 2

database -c 'DROP DATABASE rust_large_object_peer' >/dev/null
database <<'SQL' >/dev/null 2>&1
DROP SCHEMA protocol_large_objects CASCADE;
SELECT lo_unlink(4200000101::oid), lo_unlink(4200000102::oid);
DROP ROLE "LO fixture delegate", "LO fixture reader", "LO fixture writer", "LO fixture owner";
SQL
echo 'PostgreSQL large-object archives preserved OIDs, binary and sparse payloads, ownership and delegated grants, with collision-safe replay.'
