# Run inside the DbAdmin PostgreSQL test harness with the database and compose helpers.

extension_config_source=$(cat <<'SQL'
CREATE TABLE cycle_notes (left_id integer PRIMARY KEY, note text);
CREATE TABLE a_aliases (
    name text PRIMARY KEY,
    registry text NOT NULL,
    supplied boolean NOT NULL
);
CREATE TABLE a_cycle_left (
    id integer PRIMARY KEY,
    right_id integer NOT NULL,
    registry text NOT NULL
);
CREATE TABLE z_cycle_right (
    id integer PRIMARY KEY,
    left_id integer NOT NULL REFERENCES a_cycle_left(id) NOT DEFERRABLE
);
CREATE TABLE z_registry (name text PRIMARY KEY, supplied boolean NOT NULL);
ALTER TABLE a_cycle_left ADD FOREIGN KEY (right_id)
    REFERENCES z_cycle_right(id) NOT DEFERRABLE;
ALTER TABLE a_cycle_left ADD FOREIGN KEY (registry) REFERENCES z_registry(name);
ALTER TABLE cycle_notes ADD FOREIGN KEY (left_id) REFERENCES a_cycle_left(id);
ALTER TABLE a_aliases ADD FOREIGN KEY (registry) REFERENCES z_registry(name);
INSERT INTO z_registry VALUES ('packaged-registry', true);
INSERT INTO a_aliases VALUES ('packaged-alias', 'packaged-registry', true);
CREATE TABLE self_links (
    id integer PRIMARY KEY,
    parent integer NOT NULL REFERENCES self_links(id) NOT DEFERRABLE
);
CREATE SEQUENCE registry_cursor START WITH 7 INCREMENT BY 2;
SELECT pg_catalog.pg_extension_config_dump('a_aliases', 'WHERE NOT supplied');
SELECT pg_catalog.pg_extension_config_dump('cycle_notes', '');
SELECT pg_catalog.pg_extension_config_dump('a_cycle_left', '');
SELECT pg_catalog.pg_extension_config_dump('z_cycle_right', '');
SELECT pg_catalog.pg_extension_config_dump('self_links', '');
SELECT pg_catalog.pg_extension_config_dump('z_registry', 'WHERE NOT supplied');
SELECT pg_catalog.pg_extension_config_dump('registry_cursor', '');
SQL
)
extension_config_install_script() {
    "${compose[@]}" exec -T postgres sh -ec \
        'cat > "$(pg_config --sharedir)/extension/galaris_fixture_config--1.0.sql"' <<<"$1"
}
"${compose[@]}" exec -T postgres sh -ec \
    'cat > "$(pg_config --sharedir)/extension/galaris_fixture_config.control"' <<'CONTROL'
comment = 'Synthetic extension configuration fixture'
default_version = '1.0'
relocatable = true
CONTROL
extension_config_install_script "$extension_config_source"

database <<'SQL' >/dev/null
CREATE SCHEMA protocol_extension_config;
CREATE EXTENSION galaris_fixture_config SCHEMA protocol_extension_config;
INSERT INTO protocol_extension_config.z_registry VALUES ('custom-registry', false);
INSERT INTO protocol_extension_config.a_aliases VALUES ('custom-alias', 'custom-registry', false);
WITH load_left AS (INSERT INTO protocol_extension_config.a_cycle_left VALUES (1, 2, 'custom-registry')),
     load_right AS (INSERT INTO protocol_extension_config.z_cycle_right VALUES (2, 1))
SELECT 1;
INSERT INTO protocol_extension_config.cycle_notes VALUES (1, 'linked note');
INSERT INTO protocol_extension_config.self_links VALUES (11, 12), (12, 11);
SELECT setval('protocol_extension_config.registry_cursor', 41, false);
CREATE TABLE protocol_extension_config.local_notes (label text PRIMARY KEY);
INSERT INTO protocol_extension_config.local_notes VALUES ('local-note');
CREATE DATABASE rust_extension_config;
SQL
extension_config_target() {
    "${compose[@]}" exec -T -e POSTGRES_DB=rust_extension_config backend galaris-backend dbadmin "$@"
}
extension_config_archive=$(dbadmin backup save protocol_extension_config)
[[ "$extension_config_archive" == *'"custom-alias"'* && "$extension_config_archive" == *'"local-note"'* &&
   "$extension_config_archive" != *'packaged-registry'* && "$extension_config_archive" != *'packaged-alias'* ]]
extension_config_reordered=${extension_config_archive/'{"id":11,"parent":12}'/'{"parent":12,"id":11}'}
test "$extension_config_reordered" != "$extension_config_archive"
test "$(extension_config_target backup restore - <<<"$extension_config_reordered")" = '{"verdict":"restored"}'
extension_config_rows='SELECT name,registry,supplied FROM protocol_extension_config.a_aliases ORDER BY name'
test "$(database -d rust_extension_config -c "$extension_config_rows")" = \
    $'custom-alias|custom-registry|f\npackaged-alias|packaged-registry|t'
test "$(database -d rust_extension_config -c 'SELECT label FROM protocol_extension_config.local_notes')" = 'local-note'
test "$(database -d rust_extension_config -c 'SELECT last_value,is_called FROM protocol_extension_config.registry_cursor')" = '41|f'
test "$(database -d rust_extension_config -c 'SELECT l.id,r.id,l.registry,n.note
    FROM protocol_extension_config.a_cycle_left l
    JOIN protocol_extension_config.z_cycle_right r ON r.id=l.right_id AND r.left_id=l.id
    JOIN protocol_extension_config.cycle_notes n ON n.left_id=l.id')" = '1|2|custom-registry|linked note'
test "$(database -d rust_extension_config -c 'SELECT id,parent FROM protocol_extension_config.self_links ORDER BY id')" = \
    $'11|12\n12|11'

extension_config_reset() {
    database -d rust_extension_config -c 'DROP EXTENSION galaris_fixture_config; DROP SCHEMA protocol_extension_config CASCADE' >/dev/null 2>&1
}
extension_config_reset
extension_config_filter='{"extension":"galaris_fixture_config","table":{"excludes":"a_aliases"}}'
extension_config_subset=$(dbadmin backup save protocol_extension_config --filters - <<<"$extension_config_filter")
[[ "$extension_config_subset" == *'"custom-registry"'* && "$extension_config_subset" != *'"custom-alias"'* ]]
test "$(extension_config_target backup restore - <<<"$extension_config_subset")" = '{"verdict":"restored"}'
test "$(database -d rust_extension_config -c "$extension_config_rows")" = 'packaged-alias|packaged-registry|t'
test "$(database -d rust_extension_config -c 'SELECT name FROM protocol_extension_config.z_registry ORDER BY name')" = \
    $'custom-registry\npackaged-registry'
extension_config_reset
"${compose[@]}" exec -T backend sh -ec 'cat > /dataset-generated/extension-config-filter.json' <<<"$extension_config_filter"
test "$(extension_config_target backup restore - --filters /dataset-generated/extension-config-filter.json <<<"$extension_config_archive")" = '{"verdict":"restored"}'
test "$(database -d rust_extension_config -c "$extension_config_rows")" = 'packaged-alias|packaged-registry|t'
extension_config_reset
"${compose[@]}" exec -T backend rm /dataset-generated/extension-config-filter.json

extension_config_install_script "${extension_config_source/'WHERE NOT supplied'/'WHERE supplied'}"
if extension_config_error=$(extension_config_target backup restore - <<<"$extension_config_archive" 2>&1); then
    echo 'DbAdmin unexpectedly accepted a different configuration filter for the same extension version.' >&2
    exit 1
fi
[[ "$extension_config_error" == *'extension configuration catalogue differs'* ]]
test "$(database -d rust_extension_config -c "SELECT to_regnamespace('protocol_extension_config') IS NULL
    AND NOT EXISTS (SELECT FROM pg_extension WHERE extname='galaris_fixture_config')")" = t

# Keep the registry and its configuration filter unchanged. The late alias
# conflict must roll back the registry rows as well as the freshly installed extension.
extension_config_install_script "$extension_config_source
ALTER TABLE a_aliases ADD CHECK (name <> 'custom-alias');"
if extension_config_error=$(extension_config_target backup restore - <<<"$extension_config_archive" 2>&1); then
    echo 'DbAdmin unexpectedly ignored a constraint failure in extension configuration data.' >&2
    exit 1
fi
[[ "$extension_config_error" == *'SQLSTATE 23514'* ]]
test "$(database -d rust_extension_config -c "SELECT to_regnamespace('protocol_extension_config') IS NULL
    AND NOT EXISTS (SELECT FROM pg_extension WHERE extname='galaris_fixture_config')")" = t

extension_config_install_script "$extension_config_source"
extension_config_broken_cycle=$(database -v "archive=$extension_config_archive" <<'SQL'
SELECT jsonb_set(:'archive'::jsonb, '{extension_configuration}', (
    SELECT jsonb_agg(
        CASE WHEN item#>>'{relation,name}' = 'z_cycle_right'
             THEN jsonb_set(item, '{data,rows,0,left_id}', '999'::jsonb)
             ELSE item END)
    FROM jsonb_array_elements(:'archive'::jsonb->'extension_configuration') AS item
));
SQL
)
if extension_config_error=$(extension_config_target backup restore - <<<"$extension_config_broken_cycle" 2>&1); then
    echo 'DbAdmin unexpectedly accepted an invalid reference in cyclic extension configuration.' >&2
    exit 1
fi
[[ "$extension_config_error" == *'SQLSTATE 23503'* ]]
test "$(database -d rust_extension_config -c "SELECT to_regnamespace('protocol_extension_config') IS NULL
    AND NOT EXISTS (SELECT FROM pg_extension WHERE extname='galaris_fixture_config')")" = t

extension_config_unselected=$(database -v "archive=$extension_config_archive" <<'SQL'
SELECT jsonb_set(:'archive'::jsonb, '{extension_configuration}', (
    SELECT jsonb_agg(
        CASE WHEN item#>>'{relation,name}' = 'a_aliases'
             THEN jsonb_set(item, '{data,rows,0,supplied}', 'true'::jsonb)
             ELSE item END)
    FROM jsonb_array_elements(:'archive'::jsonb->'extension_configuration') AS item
));
SQL
)
if extension_config_error=$(extension_config_target backup restore - <<<"$extension_config_unselected" 2>&1); then
    echo 'DbAdmin unexpectedly accepted a configuration row outside the live PostgreSQL filter.' >&2
    exit 1
fi
[[ "$extension_config_error" == *'Restored rows differ from PostgreSQL extension configuration'* ]]
test "$(database -d rust_extension_config -c "SELECT to_regnamespace('protocol_extension_config') IS NULL")" = t

database <<'SQL' >/dev/null
CREATE SCHEMA protocol_extension_members;
ALTER TABLE protocol_extension_config.a_aliases SET SCHEMA protocol_extension_members;
SQL
extension_config_member=$(dbadmin backup save protocol_extension_members)
[[ "$extension_config_member" == *'"custom-alias"'* && "$extension_config_member" != *'"local-note"'* ]]
if extension_config_error=$(extension_config_target backup restore - <<<"$extension_config_member" 2>&1); then
    echo 'DbAdmin unexpectedly restored extension-owned rows without the extension on the target.' >&2
    exit 1
fi
test "$(database -d rust_extension_config -c "SELECT to_regnamespace('protocol_extension_members') IS NULL")" = t
database -d rust_extension_config <<'SQL' >/dev/null
CREATE SCHEMA protocol_extension_config;
CREATE EXTENSION galaris_fixture_config SCHEMA protocol_extension_config;
CREATE SCHEMA protocol_extension_members;
ALTER TABLE protocol_extension_config.a_aliases SET SCHEMA protocol_extension_members;
SQL
if extension_config_error=$(extension_config_target backup restore - <<<"$extension_config_member" 2>&1); then
    echo 'DbAdmin unexpectedly accepted a missing extension configuration foreign key.' >&2
    exit 1
fi
[[ "$extension_config_error" == *'SQLSTATE 23503'* ]]
test "$(database -d rust_extension_config -c 'SELECT name FROM protocol_extension_members.a_aliases')" = packaged-alias
database -d rust_extension_config -c "INSERT INTO protocol_extension_config.z_registry VALUES ('custom-registry', false)" >/dev/null
test "$(extension_config_target backup restore - <<<"$extension_config_member")" = '{"verdict":"restored"}'
test "$(database -d rust_extension_config -c 'SELECT name,registry,supplied FROM protocol_extension_members.a_aliases ORDER BY name')" = \
    $'custom-alias|custom-registry|f\npackaged-alias|packaged-registry|t'
test "$(database -d rust_extension_config -c 'SELECT last_value,is_called FROM protocol_extension_config.registry_cursor')" = '7|f'

database -c 'DROP DATABASE rust_extension_config' >/dev/null
database -c 'DROP EXTENSION galaris_fixture_config; DROP SCHEMA protocol_extension_members, protocol_extension_config CASCADE' >/dev/null 2>&1
"${compose[@]}" exec -T postgres sh -ec 'dir=$(pg_config --sharedir)/extension; rm "$dir/galaris_fixture_config.control" "$dir/galaris_fixture_config--1.0.sql"'
echo 'PostgreSQL extension configuration data respects native filters, foreign keys, scoped backups and transactional restore.'
