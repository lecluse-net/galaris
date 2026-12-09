# Qualify the populated, two-phase PostgreSQL CHECK and FK lifecycle.
validate_existing_constraints() {
    local old target partial_repair repair_target root_only state rows after report failure status
    database <<'SQL' >/dev/null
CREATE SCHEMA protocol_constraint_validation;
CREATE SCHEMA protocol_constraint_validation_child;
CREATE TABLE protocol_constraint_validation.parents (id integer PRIMARY KEY);
CREATE TABLE protocol_constraint_validation.ledger (
    id integer PRIMARY KEY, amount integer NOT NULL, parent_id integer NOT NULL,
    marker integer NOT NULL DEFAULT 7
);
CREATE TABLE protocol_constraint_validation_child.inherited () INHERITS (protocol_constraint_validation.ledger);
INSERT INTO protocol_constraint_validation.parents VALUES (1);
INSERT INTO protocol_constraint_validation.ledger (id, amount, parent_id) VALUES (11, -5, 99);
INSERT INTO protocol_constraint_validation_child.inherited (id, amount, parent_id) VALUES (12, 6, 1);
ALTER TABLE protocol_constraint_validation.ledger ADD CONSTRAINT amount_positive CHECK (amount > 0) NOT VALID;
ALTER TABLE protocol_constraint_validation.ledger ADD CONSTRAINT ledger_parent FOREIGN KEY (parent_id)
    REFERENCES protocol_constraint_validation.parents (id) NOT VALID;
COMMENT ON CONSTRAINT amount_positive ON protocol_constraint_validation.ledger IS 'synthetic native check';
COMMENT ON CONSTRAINT ledger_parent ON protocol_constraint_validation.ledger IS 'synthetic native fk';
SQL
    validation_snapshot() {
        database -c "SELECT conrelid::regclass, conname, oid, convalidated,
            obj_description(oid, 'pg_constraint') FROM pg_constraint
            WHERE conname IN ('amount_positive', 'ledger_parent')
              AND conrelid IN ('protocol_constraint_validation.ledger'::regclass,
                'protocol_constraint_validation_child.inherited'::regclass)
            ORDER BY conrelid::regclass::text, conname"
    }
    validation_rows() {
        database -c 'SELECT id, amount, parent_id, marker, xmin FROM protocol_constraint_validation.ledger ORDER BY id'
    }
    old=$(dbadmin ddl export protocol_constraint_validation protocol_constraint_validation_child)
    [[ "$old" == *'CHECK (amount > 0) NOT VALID'* && "$old" == *'REFERENCES parents(id) NOT VALID'* ]]
    target=${old// NOT VALID/}
    target=${target//\"default\": \"7\"/\"default\": \"9\"}
    [[ "$target" == *'"default": "9"'* && "$target" != *'"default": "7"'* ]]
    state=$(validation_snapshot)
    rows=$(validation_rows)

    root_only=$(dbadmin ddl export protocol_constraint_validation)
    root_only=${root_only// NOT VALID/}
    status=0
    failure=$(dbadmin ddl apply - <<<"$root_only" 2>&1) || status=$?
    [[ "$status" == 1 && "$failure" == *'protocol_constraint_validation_child'*'outside the DDL scope'* ]]
    [[ "$(validation_snapshot)" == "$state" && "$(validation_rows)" == "$rows" ]]

    report=$(dbadmin ddl diff - <<<"$target")
    [[ "$report" == *'VALIDATE CONSTRAINT'* && "$report" != *'DROP CONSTRAINT'* && "$report" != *'ADD CONSTRAINT'* ]]
    status=0
    failure=$(dbadmin ddl apply - <<<"$target" 2>&1) || status=$?
    [[ "$status" == 1 && "$failure" == *'SQLSTATE 23514'* ]]
    [[ "$(validation_snapshot)" == "$state" && "$(validation_rows)" == "$rows" ]]
    [[ "$(dbadmin ddl export protocol_constraint_validation protocol_constraint_validation_child)" == "$old" ]]

    partial_repair="${target%?}, \"datasets\": [{\"schema\":\"protocol_constraint_validation\",\"table\":\"ledger\",
        \"key\":[\"id\"],\"rows\":[{\"id\":11,\"amount\":5,\"parent_id\":99,\"marker\":7}]}]}"
    status=0
    failure=$(dbadmin ddl apply - <<<"$partial_repair" 2>&1) || status=$?
    [[ "$status" == 1 && "$failure" == *'SQLSTATE 23503'* ]]
    [[ "$(validation_snapshot)" == "$state" && "$(validation_rows)" == "$rows" ]]
    [[ "$(dbadmin ddl export protocol_constraint_validation protocol_constraint_validation_child)" == "$old" ]]

    repair_target=${partial_repair/\"parent_id\":99/\"parent_id\":1}
    report=$(dbadmin ddl apply - <<<"$repair_target")
    [[ "$report" == *'VALIDATE CONSTRAINT'* && "$report" != *'DROP CONSTRAINT'* && "$report" != *'ADD CONSTRAINT'* ]]
    after=$(validation_snapshot)
    [[ "$after" == "${state//|f|/|t|}" ]]
    [[ "$(database -c 'SELECT id, amount, parent_id, marker FROM protocol_constraint_validation.ledger ORDER BY id')" == $'11|5|1|7\n12|6|1|7' ]]
    [[ "$(dbadmin ddl export protocol_constraint_validation protocol_constraint_validation_child)" == "$target" ]]
    rows=$(validation_rows)
    report=$(dbadmin ddl apply - <<<"$repair_target")
    [[ "$report" == *'"steps": []'* && "$(validation_snapshot)" == "$after" && "$(validation_rows)" == "$rows" ]]
    database -c 'DROP SCHEMA protocol_constraint_validation_child, protocol_constraint_validation CASCADE' >/dev/null 2>&1
    echo 'PostgreSQL validated existing CHECK and FK identities after backfill, protected the inherited scope, rolled back invalid data and replayed without rewriting rows.'
}
validate_existing_constraints
unset -f validate_existing_constraints validation_snapshot validation_rows
