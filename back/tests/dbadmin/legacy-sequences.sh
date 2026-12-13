# Run inside the DbAdmin PostgreSQL test harness with its database and dbadmin helpers.

database <<'SQL' >/dev/null
CREATE SCHEMA protocol_legacy_sequences;
SET search_path = protocol_legacy_sequences;
CREATE SEQUENCE items_id_seq START WITH 10 INCREMENT BY 2;
CREATE TABLE items (id bigint PRIMARY KEY);
INSERT INTO items VALUES (50);
CREATE SEQUENCE defaulted_id_seq;
CREATE TABLE defaulted (id int PRIMARY KEY DEFAULT nextval('defaulted_id_seq'));
INSERT INTO defaulted VALUES (14);
CREATE SEQUENCE shared_id_seq;
CREATE TABLE shared (id bigint PRIMARY KEY);
INSERT INTO shared VALUES (500);
CREATE TABLE outside_consumer (id bigint DEFAULT nextval('shared_id_seq'));
CREATE SEQUENCE no_id_id_seq;
CREATE TABLE no_id (label text);
SQL

legacy_repair=$(dbadmin repair-sequences protocol_legacy_sequences)
[[ "$legacy_repair" == *'defaulted_id_seq'*'items_id_seq'* &&
   "$legacy_repair" != *'shared_id_seq'* && "$legacy_repair" != *'no_id_id_seq'* ]]
test "$(dbadmin repair-sequences protocol_legacy_sequences)" = '[]'
test "$(dbadmin sequence next protocol_legacy_sequences items_id_seq)" = 52
test "$(database -c 'INSERT INTO protocol_legacy_sequences.defaulted DEFAULT VALUES RETURNING id')" = $'15\nINSERT 0 1'
test "$(database -c 'SELECT pg_get_serial_sequence($$protocol_legacy_sequences.items$$,$$id$$) IS NULL')" = t
test "$(database -c 'SELECT last_value,is_called FROM protocol_legacy_sequences.shared_id_seq')" = '1|f'
test "$(database -c 'SELECT last_value,is_called FROM protocol_legacy_sequences.no_id_id_seq')" = '1|f'

legacy_sequence_archive=$(dbadmin backup save protocol_legacy_sequences --transforms - <<'JSON'
{"protocol_legacy_sequences":{"items":"SELECT input.row || jsonb_build_object('id', (input.row->>'id')::bigint + 100)"}}
JSON
)
database -c 'DROP SCHEMA protocol_legacy_sequences CASCADE' >/dev/null 2>&1
dbadmin backup restore - <<<"$legacy_sequence_archive" >/dev/null
test "$(database -c 'SELECT id FROM protocol_legacy_sequences.items')" = 150
test "$(dbadmin sequence next protocol_legacy_sequences items_id_seq)" = 152
test "$(database -c 'SELECT last_value,is_called FROM protocol_legacy_sequences.shared_id_seq')" = '1|f'
database -c 'DROP SCHEMA protocol_legacy_sequences CASCADE' >/dev/null 2>&1
echo 'PostgreSQL legacy sequences repair conventional identifiers, preserve shared sequences and replay transformed identifiers.'
