# DbAdmin must alter a populated domain in place, keeping catalog identity,
# dependencies and access. A failing native validation must roll back its plan.
database <<'SQL' >/dev/null
CREATE SCHEMA protocol_domain_evolve;
CREATE ROLE protocol_domain_consumer;
CREATE DOMAIN protocol_domain_evolve.amount AS integer DEFAULT 1
    CONSTRAINT "Amount ""positive""" CHECK (VALUE > 0);
COMMENT ON DOMAIN protocol_domain_evolve.amount IS 'amount documentation';
COMMENT ON CONSTRAINT "Amount ""positive""" ON DOMAIN protocol_domain_evolve.amount IS 'positive documentation';
REVOKE USAGE ON DOMAIN protocol_domain_evolve.amount FROM PUBLIC;
GRANT USAGE ON DOMAIN protocol_domain_evolve.amount TO protocol_domain_consumer;
CREATE TABLE protocol_domain_evolve.items (
    id integer PRIMARY KEY,
    amount protocol_domain_evolve.amount
);
INSERT INTO protocol_domain_evolve.items VALUES (1, 5), (2, NULL);
SQL
domain_identity_sql="
    SELECT t.oid, t.typowner, t.typacl, obj_description(t.oid), a.attrelid, a.atttypid
    FROM pg_type t JOIN pg_attribute a ON a.atttypid = t.oid
    WHERE a.attrelid = 'protocol_domain_evolve.items'::regclass
      AND a.attname = 'amount'"
domain_identity=$(database -c "$domain_identity_sql")
[[ -n "$domain_identity" ]]
domain_original=$(dbadmin ddl export protocol_domain_evolve)
# The JSON stores the definition as a string, so escaped SQL identifiers remain
# part of that string during the edit.
domain_target=${domain_original/"DEFAULT 1"/'DEFAULT 4 CONSTRAINT \"not missing\" NOT NULL'}
domain_target=${domain_target/"CHECK ((VALUE > 0))"/"CHECK ((VALUE > 2))"}
domain_preview=$(dbadmin ddl diff - <<<"$domain_target")
[[ "$domain_preview" == *'SET DEFAULT 4'* && "$domain_preview" == *'ADD CONSTRAINT'* ]]
[[ "$domain_preview" != *'DROP DOMAIN'* && "$domain_preview" != *'CREATE DOMAIN'* ]]
if domain_error=$(dbadmin ddl apply - <<<"$domain_target" 2>&1); then
    printf 'Domain unexpectedly accepted NOT NULL with a null row\n' >&2
    exit 1
fi
[[ "$domain_error" == *'SQLSTATE 23502'* ]]
[[ "$(dbadmin ddl export protocol_domain_evolve)" == "$domain_original" ]]
[[ "$(database -c "$domain_identity_sql")" == "$domain_identity" ]]
[[ "$(database -c 'SELECT id, amount FROM protocol_domain_evolve.items ORDER BY id')" == $'1|5\n2|' ]]
database -c 'UPDATE protocol_domain_evolve.items SET amount=6 WHERE id=2' >/dev/null

dbadmin ddl apply - <<<"$domain_target" >/dev/null
[[ "$(dbadmin ddl diff - <<<"$domain_target")" == *'"steps": []'* ]]
[[ "$(database -c "$domain_identity_sql")" == "$domain_identity" ]]
[[ "$(database -c 'SELECT id, amount FROM protocol_domain_evolve.items ORDER BY id')" == $'1|5\n2|6' ]]
[[ "$(database -c "SELECT obj_description(oid) FROM pg_constraint WHERE contypid = 'protocol_domain_evolve.amount'::regtype AND contype = 'c'")" == 'positive documentation' ]]
[[ "$(database -q -c 'INSERT INTO protocol_domain_evolve.items(id) VALUES (3) RETURNING amount')" == 4 ]]

domain_strict=$(dbadmin ddl export protocol_domain_evolve)
domain_bad_check=${domain_strict/"DEFAULT 4"/"DEFAULT 10"}
domain_bad_check=${domain_bad_check/"CHECK ((VALUE > 2))"/"CHECK ((VALUE > 7))"}
if domain_error=$(dbadmin ddl apply - <<<"$domain_bad_check" 2>&1); then
    printf 'Domain unexpectedly accepted a CHECK that existing rows violate\n' >&2
    exit 1
fi
[[ "$domain_error" == *'SQLSTATE 23514'* ]]
[[ "$(dbadmin ddl export protocol_domain_evolve)" == "$domain_strict" ]]
[[ "$(database -c "$domain_identity_sql")" == "$domain_identity" ]]

domain_pending_target=${domain_strict/"CHECK ((VALUE > 2))"/"CHECK ((VALUE > 2)) CONSTRAINT upper_bound CHECK ((VALUE < 5)) NOT VALID"}
dbadmin ddl apply - <<<"$domain_pending_target" >/dev/null
[[ "$(dbadmin ddl diff - <<<"$domain_pending_target")" == *'"steps": []'* ]]
domain_pending=$(dbadmin ddl export protocol_domain_evolve)
domain_pending_constraint="SELECT oid, convalidated FROM pg_constraint
    WHERE contypid = 'protocol_domain_evolve.amount'::regtype AND conname = 'upper_bound'"
domain_pending_receipt=$(database -c "$domain_pending_constraint")
[[ "$domain_pending_receipt" == *'|f' ]]
if domain_error=$(database -c 'INSERT INTO protocol_domain_evolve.items VALUES (4, 8)' 2>&1); then
    printf 'Unvalidated domain CHECK was bypassed by new writes\n' >&2
    exit 1
fi
[[ "$domain_error" == *'upper_bound'* ]]

domain_restore=${domain_pending//protocol_domain_evolve/protocol_domain_restore}
dbadmin ddl apply - <<<"$domain_restore" >/dev/null
[[ "$(dbadmin ddl diff - <<<"$domain_restore")" == *'"steps": []'* ]]
[[ "$(database -c "SELECT convalidated FROM pg_constraint WHERE contypid = 'protocol_domain_restore.amount'::regtype AND conname = 'upper_bound'")" == f ]]

domain_validate=${domain_pending/"CHECK ((VALUE < 5)) NOT VALID"/"CHECK ((VALUE < 5))"}
[[ "$(dbadmin ddl diff - <<<"$domain_validate")" == *'VALIDATE CONSTRAINT'* ]]
if domain_error=$(dbadmin ddl apply - <<<"$domain_validate" 2>&1); then
    printf 'Domain unexpectedly validated a CHECK violated by historical rows\n' >&2
    exit 1
fi
[[ "$domain_error" == *'SQLSTATE 23514'* ]]
[[ "$(database -c "$domain_pending_constraint")" == "$domain_pending_receipt" ]]
database -c 'UPDATE protocol_domain_evolve.items SET amount=4 WHERE amount >= 5' >/dev/null
dbadmin ddl apply - <<<"$domain_validate" >/dev/null
[[ "$(database -c "$domain_pending_constraint")" == "${domain_pending_receipt%|f}|t" ]]
[[ "$(dbadmin ddl diff - <<<"$domain_validate")" == *'"steps": []'* ]]

domain_relaxed=${domain_validate/' DEFAULT 4 CONSTRAINT \"not missing\" NOT NULL'/}
domain_relaxed=${domain_relaxed/" CONSTRAINT upper_bound CHECK ((VALUE < 5))"/}
dbadmin ddl apply - <<<"$domain_relaxed" >/dev/null
[[ "$(dbadmin ddl diff - <<<"$domain_relaxed")" == *'"steps": []'* ]]
[[ "$(database -c "$domain_identity_sql")" == "$domain_identity" ]]
[[ "$(database -q -c 'INSERT INTO protocol_domain_evolve.items(id) VALUES (4) RETURNING amount IS NULL')" == t ]]

domain_bad_base=${domain_relaxed/"integer CONSTRAINT"/"bigint CONSTRAINT"}
if domain_error=$(dbadmin ddl apply - --prune <<<"$domain_bad_base" 2>&1); then
    printf 'Domain unexpectedly replaced its base type in place\n' >&2
    exit 1
fi
[[ "$domain_error" == *'Changing the base type or collation requires an explicit migration'* ]]
[[ "$(database -c "$domain_identity_sql")" == "$domain_identity" ]]
