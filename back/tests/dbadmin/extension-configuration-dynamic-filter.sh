# Run inside the DbAdmin PostgreSQL test harness with the database and compose helpers.

extension_dynamic_source=$(cat <<'SQL'
CREATE TABLE config_left (id integer PRIMARY KEY, right_id integer NOT NULL, payload text NOT NULL);
CREATE TABLE config_right (
    id integer PRIMARY KEY,
    left_id integer NOT NULL REFERENCES config_left(id) NOT DEFERRABLE,
    payload text NOT NULL
);
ALTER TABLE config_left ADD FOREIGN KEY (right_id) REFERENCES config_right(id) NOT DEFERRABLE;
CREATE TABLE config_notes (payload text NOT NULL);
WITH l AS (INSERT INTO config_left VALUES (0, 0, 'packaged-left')),
     r AS (INSERT INTO config_right VALUES (0, 0, 'packaged-right'))
SELECT 1;
INSERT INTO config_notes VALUES ('packaged-note');
SELECT pg_catalog.pg_extension_config_dump('config_left',
    'WHERE id <> 0 OR NOT EXISTS (SELECT FROM config_right WHERE id = 1)');
SELECT pg_catalog.pg_extension_config_dump('config_right', 'WHERE id <> 0');
SELECT pg_catalog.pg_extension_config_dump('config_notes', 'WHERE payload <> ''packaged-note''');
SQL
)
extension_dynamic_install() {
    "${compose[@]}" exec -T postgres sh -ec \
        'cat > "$(pg_config --sharedir)/extension/galaris_fixture_dynamic_filter--1.0.sql"' <<<"$1"
}
"${compose[@]}" exec -T postgres sh -ec \
    'cat > "$(pg_config --sharedir)/extension/galaris_fixture_dynamic_filter.control"' <<'CONTROL'
comment = 'Synthetic extension configuration with a cross-table filter'
default_version = '1.0'
relocatable = true
CONTROL
extension_dynamic_install "$extension_dynamic_source"

database <<'SQL' >/dev/null
CREATE SCHEMA protocol_extension_dynamic;
CREATE EXTENSION galaris_fixture_dynamic_filter SCHEMA protocol_extension_dynamic;
WITH l AS (INSERT INTO protocol_extension_dynamic.config_left VALUES (1, 1, 'user-left')),
     r AS (INSERT INTO protocol_extension_dynamic.config_right VALUES (1, 1, 'user-right'))
SELECT 1;
INSERT INTO protocol_extension_dynamic.config_notes VALUES ('user-note'), ('user-note');
CREATE DATABASE rust_extension_dynamic;
SQL
extension_dynamic_target() {
    "${compose[@]}" exec -T -e POSTGRES_DB=rust_extension_dynamic backend galaris-backend dbadmin "$@"
}
extension_dynamic_archive=$(dbadmin backup save protocol_extension_dynamic)
[[ "$extension_dynamic_archive" == *'"user-left"'* &&
   "$extension_dynamic_archive" != *'"packaged-left"'* ]]

database -d rust_extension_dynamic <<'SQL' >/dev/null
CREATE SCHEMA protocol_extension_dynamic;
CREATE EXTENSION galaris_fixture_dynamic_filter SCHEMA protocol_extension_dynamic;
SQL
extension_dynamic_selected='SELECT id, payload FROM protocol_extension_dynamic.config_left
    WHERE id <> 0 OR NOT EXISTS (SELECT FROM protocol_extension_dynamic.config_right WHERE id = 1)
    ORDER BY id'
test "$(database -d rust_extension_dynamic -c "$extension_dynamic_selected")" = '0|packaged-left'
test "$(extension_dynamic_target backup restore - <<<"$extension_dynamic_archive")" = '{"verdict":"restored"}'
test "$(database -d rust_extension_dynamic -c "$extension_dynamic_selected")" = '1|user-left'
extension_dynamic_physical='SELECT l.id, l.payload, r.payload
    FROM protocol_extension_dynamic.config_left l
    JOIN protocol_extension_dynamic.config_right r ON r.id = l.right_id AND r.left_id = l.id
    ORDER BY l.id'
test "$(database -d rust_extension_dynamic -c "$extension_dynamic_physical")" = \
    $'0|packaged-left|packaged-right\n1|user-left|user-right'
extension_dynamic_notes='SELECT payload FROM protocol_extension_dynamic.config_notes ORDER BY payload'
test "$(database -d rust_extension_dynamic -c "$extension_dynamic_notes")" = \
    $'packaged-note\nuser-note\nuser-note'
database -d rust_extension_dynamic -c 'DROP EXTENSION galaris_fixture_dynamic_filter' >/dev/null

extension_dynamic_rewrite=$(cat <<'SQL'
CREATE FUNCTION rewrite_packaged_left() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    UPDATE protocol_extension_dynamic.config_left SET payload = 'rewritten-packaged-left' WHERE id = 0;
    RETURN NEW;
END;
$$;
CREATE TRIGGER rewrite_packaged_left AFTER INSERT ON config_right
    FOR EACH ROW WHEN (NEW.id = 1) EXECUTE FUNCTION rewrite_packaged_left();
SQL
)
extension_dynamic_install "$extension_dynamic_source
$extension_dynamic_rewrite"
database -d rust_extension_dynamic -c \
    'CREATE EXTENSION galaris_fixture_dynamic_filter SCHEMA protocol_extension_dynamic' >/dev/null
if extension_dynamic_error=$(extension_dynamic_target backup restore - <<<"$extension_dynamic_archive" 2>&1); then
    echo 'Restore unexpectedly accepted a trigger rewriting a packaged configuration row.' >&2
    exit 1
fi
if [[ "$extension_dynamic_error" != *'Restoring PostgreSQL extension configuration changed unexpected rows in'* ]]; then
    printf 'Expected the packaged configuration row verification to fail. Got %s\n' "$extension_dynamic_error" >&2
    exit 1
fi
test "$(database -d rust_extension_dynamic -c "$extension_dynamic_physical")" = '0|packaged-left|packaged-right'
test "$(database -d rust_extension_dynamic -c "$extension_dynamic_selected")" = '0|packaged-left'
test "$(database -d rust_extension_dynamic -c "$extension_dynamic_notes")" = 'packaged-note'
test "$(database -d rust_extension_dynamic -c "SELECT extversion FROM pg_extension WHERE extname = 'galaris_fixture_dynamic_filter'")" = '1.0'

database -c 'DROP DATABASE rust_extension_dynamic' >/dev/null
database -c 'DROP EXTENSION galaris_fixture_dynamic_filter; DROP SCHEMA protocol_extension_dynamic' >/dev/null
"${compose[@]}" exec -T postgres sh -ec 'd="$(pg_config --sharedir)/extension"; rm "$d/galaris_fixture_dynamic_filter.control" "$d/galaris_fixture_dynamic_filter--1.0.sql"'
echo 'PostgreSQL extension configuration preserved packaged rows across a dynamic filter and rolled back cross-table rewrites.'
