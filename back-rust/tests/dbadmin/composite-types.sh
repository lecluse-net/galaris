# Evolve a type used by stored rows without replacing its OID or breaking
# dependent views. Native PostgreSQL errors must roll back the whole plan.
database <<'SQL' >/dev/null
CREATE SCHEMA protocol_composite_types;
CREATE SCHEMA protocol_composite_consumers;
CREATE ROLE protocol_composite_consumer;
CREATE TYPE protocol_composite_types.entry AS (
    "quantity, subtotal" numeric(12,2),
    label text,
    obsolete text
);
COMMENT ON TYPE protocol_composite_types.entry IS 'entry documentation';
COMMENT ON COLUMN protocol_composite_types.entry."quantity, subtotal" IS 'retained field';
COMMENT ON COLUMN protocol_composite_types.entry.obsolete IS 'discarded field';
REVOKE USAGE ON TYPE protocol_composite_types.entry FROM PUBLIC;
GRANT USAGE ON TYPE protocol_composite_types.entry TO protocol_composite_consumer;
CREATE TYPE protocol_composite_types.available AS (counter integer, description text);
CREATE TABLE protocol_composite_types.items (
    id integer PRIMARY KEY,
    payload protocol_composite_types.entry
);
INSERT INTO protocol_composite_types.items VALUES (1, ROW(10.25, 'first', 'legacy'));
CREATE VIEW protocol_composite_consumers.retained AS
SELECT (payload)."quantity, subtotal" AS subtotal FROM protocol_composite_types.items;
CREATE VIEW protocol_composite_consumers.blocking AS
SELECT (payload).obsolete AS obsolete FROM protocol_composite_types.items;
SQL
composite_identity_sql="
    SELECT t.oid, t.typowner, t.typacl, obj_description(t.oid), a.attrelid, a.atttypid
    FROM pg_type t JOIN pg_attribute a ON a.atttypid = t.oid
    WHERE a.attrelid = 'protocol_composite_types.items'::regclass
      AND a.attname = 'payload'"
composite_identity=$(database -c "$composite_identity_sql")
[[ -n "$composite_identity" ]]
composite_unused_identity=$(database -c "SELECT 'protocol_composite_types.available'::regtype::oid")
composite_original=$(dbadmin ddl export protocol_composite_types)
composite_add=${composite_original/'obsolete text)'/'obsolete text, \"package, dimensions\" integer[])'}
composite_preview=$(dbadmin ddl diff - <<<"$composite_add")
[[ "$composite_preview" == *'ADD ATTRIBUTE'* ]]
[[ "$composite_preview" != *'CREATE TYPE'* && "$composite_preview" != *'DROP TYPE'* ]]
dbadmin ddl apply - <<<"$composite_add" >/dev/null
[[ "$(dbadmin ddl diff - <<<"$composite_add")" == *'"steps": []'* ]]
[[ "$(database -c "$composite_identity_sql")" == "$composite_identity" ]]
[[ "$(database -c 'SELECT id, (payload)."quantity, subtotal", (payload).label,
         (payload).obsolete, (payload)."package, dimensions" IS NULL FROM protocol_composite_types.items')" == '1|10.25|first|legacy|t' ]]
database -c 'UPDATE protocol_composite_types.items SET payload."package, dimensions" = ARRAY[3,5]' >/dev/null

composite_expanded=$(dbadmin ddl export protocol_composite_types)
composite_bad_type=${composite_expanded/'counter integer'/'counter bigint'}
composite_bad_type=${composite_bad_type/'numeric(12,2)'/'numeric(16,2)'}
if composite_error=$(dbadmin ddl apply - --prune <<<"$composite_bad_type" 2>&1); then
    printf 'The composite accepted an unsupported type change with stored rows\n' >&2
    exit 1
fi
[[ "$composite_error" == *'SQLSTATE 0A000'* ]]
[[ "$(dbadmin ddl export protocol_composite_types)" == "$composite_expanded" ]]
[[ "$(database -c "$composite_identity_sql")" == "$composite_identity" ]]

composite_reordered=${composite_expanded/'\"quantity, subtotal\" numeric(12,2), label text'/'label text, \"quantity, subtotal\" numeric(12,2)'}
if composite_error=$(dbadmin ddl apply - --prune <<<"$composite_reordered" 2>&1); then
    printf 'The composite accepted a destructive attribute reorder\n' >&2
    exit 1
fi
[[ "$composite_error" == *'Changing the order of composite attributes requires an explicit migration'* ]]

composite_target=${composite_expanded/'obsolete text, '/}
composite_target=${composite_target/'"obsolete": "discarded field",'/}
composite_target=${composite_target/'counter integer, description text)'/'counter bigint, description text COLLATE pg_catalog.\"C\")'}
if composite_error=$(dbadmin ddl apply - <<<"$composite_target" 2>&1); then
    printf 'The composite removed an attribute without pruning authorization\n' >&2
    exit 1
fi
[[ "$composite_error" == *'Removal needs explicit authorization for composite attributes'* ]]
if composite_error=$(dbadmin ddl apply - --prune <<<"$composite_target" 2>&1); then
    printf 'The composite removed a field used by a view outside the target\n' >&2
    exit 1
fi
[[ "$composite_error" == *'SQLSTATE 2BP01'* ]]
[[ "$(dbadmin ddl export protocol_composite_types)" == "$composite_expanded" ]]
[[ "$(database -c 'SELECT obsolete FROM protocol_composite_consumers.blocking')" == legacy ]]
database -c 'DROP VIEW protocol_composite_consumers.blocking' >/dev/null

dbadmin ddl apply - --prune <<<"$composite_target" >/dev/null
[[ "$(dbadmin ddl diff - <<<"$composite_target")" == *'"steps": []'* ]]
[[ "$(database -c "$composite_identity_sql")" == "$composite_identity" ]]
[[ "$(database -c 'SELECT id, (payload)."quantity, subtotal", (payload).label,
         (payload)."package, dimensions" FROM protocol_composite_types.items')" == '1|10.25|first|{3,5}' ]]
[[ "$(database -c 'SELECT subtotal FROM protocol_composite_consumers.retained')" == 10.25 ]]
[[ "$(database -c "SELECT col_description(attrelid, attnum)
    FROM pg_attribute WHERE attrelid = 'protocol_composite_types.entry'::regclass
    AND attname = 'quantity, subtotal'")" == 'retained field' ]]
[[ "$(database -c "SELECT 'protocol_composite_types.available'::regtype::oid")" == "$composite_unused_identity" ]]
[[ "$(database -c "SELECT format_type(atttypid, atttypmod)
    FROM pg_attribute WHERE attrelid = 'protocol_composite_types.available'::regclass
    AND attname = 'counter'")" == bigint ]]
[[ "$(database -c "SELECT attcollation = 'pg_catalog.\"C\"'::regcollation
    FROM pg_attribute WHERE attrelid = 'protocol_composite_types.available'::regclass
    AND attname = 'description'")" == t ]]

composite_attribute_sql="SELECT attnum, col_description(attrelid, attnum)
    FROM pg_attribute WHERE attrelid = 'protocol_composite_types.entry'::regclass
    AND attname ="
composite_attribute_identity=$(database -c "$composite_attribute_sql 'quantity, subtotal'")
composite_rename=${composite_target/'\"quantity, subtotal\" numeric'/'\"net total\" numeric'}
composite_rename=${composite_rename/'"quantity, subtotal": "retained field"'/'"net total": "retained field"'}
composite_rename=${composite_rename%?}', "renames":[{
    "kind":"composite-attribute","schema":"protocol_composite_types","composite":"entry",
    "from":"quantity, subtotal","to":"net total"
}]}'
composite_preview=$(dbadmin ddl diff - <<<"$composite_rename")
[[ "$composite_preview" == *'RENAME ATTRIBUTE'* && "$composite_preview" != *'DROP ATTRIBUTE'* ]]
[[ "$(database -c "$composite_attribute_sql 'quantity, subtotal'")" == "$composite_attribute_identity" ]]
dbadmin ddl apply - <<<"$composite_rename" >/dev/null
[[ "$(dbadmin ddl diff - <<<"$composite_rename")" == *'"steps": []'* ]]
[[ "$(database -c "$composite_identity_sql")" == "$composite_identity" ]]
[[ "$(database -c "$composite_attribute_sql 'net total'")" == "$composite_attribute_identity" ]]
[[ "$(database -c 'SELECT (payload)."net total" FROM protocol_composite_types.items')" == 10.25 ]]
[[ "$(database -c 'SELECT subtotal FROM protocol_composite_consumers.retained')" == 10.25 ]]

composite_renamed=$(dbadmin ddl export protocol_composite_types)
composite_collision=${composite_renamed/'counter bigint, '/}
composite_collision=${composite_collision%?}', "renames":[{
    "kind":"composite-attribute","schema":"protocol_composite_types","composite":"available",
    "from":"counter","to":"description"
}]}'
if composite_error=$(dbadmin ddl apply - --prune <<<"$composite_collision" 2>&1); then
    printf 'The composite rename overwrote an existing attribute\n' >&2
    exit 1
fi
[[ "$composite_error" == *'Both names of a DDL rename exist'* ]]
[[ "$(dbadmin ddl export protocol_composite_types)" == "$composite_renamed" ]]

database <<'SQL' >/dev/null
CREATE TABLE protocol_composite_consumers.typed OF protocol_composite_types.available;
INSERT INTO protocol_composite_consumers.typed VALUES (35, 'external row');
SQL
composite_typed_target=${composite_renamed/'description text COLLATE pg_catalog.\"C\")'/'description text COLLATE pg_catalog.\"C\", note text)'}
if composite_error=$(dbadmin ddl apply - --prune <<<"$composite_typed_target" 2>&1); then
    printf 'The composite implicitly altered a dependent typed table\n' >&2
    exit 1
fi
[[ "$composite_error" == *'SQLSTATE 2BP01'* ]]
[[ "$(database -c 'SELECT * FROM protocol_composite_consumers.typed')" == '35|external row' ]]
