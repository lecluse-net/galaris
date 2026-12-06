check_materialized_backup_owner() {
    local archive failure
    database <<'SQL' >/dev/null
CREATE ROLE protocol_backup_summary_owner NOLOGIN;
CREATE ROLE protocol_backup_report_owner NOLOGIN;
CREATE SCHEMA protocol_backup_materialized_data;
CREATE SCHEMA protocol_backup_materialized_view;
CREATE SCHEMA protocol_backup_materialized_external;

CREATE TABLE protocol_backup_materialized_data.entries(id integer, tenant name);
ALTER TABLE protocol_backup_materialized_data.entries ENABLE ROW LEVEL SECURITY;
ALTER TABLE protocol_backup_materialized_data.entries FORCE ROW LEVEL SECURITY;
CREATE POLICY visible_entries ON protocol_backup_materialized_data.entries FOR SELECT
    TO protocol_backup_summary_owner USING (tenant = current_user);
INSERT INTO protocol_backup_materialized_data.entries VALUES
    (1, 'protocol_backup_summary_owner'), (2, 'protocol_backup_report_owner');
GRANT USAGE ON SCHEMA protocol_backup_materialized_data TO protocol_backup_summary_owner;
GRANT SELECT ON protocol_backup_materialized_data.entries TO protocol_backup_summary_owner;

CREATE TABLE protocol_backup_materialized_external.allowed_entries(id integer);
INSERT INTO protocol_backup_materialized_external.allowed_entries VALUES (1), (2);
GRANT USAGE ON SCHEMA protocol_backup_materialized_external TO protocol_backup_report_owner;
GRANT SELECT ON protocol_backup_materialized_external.allowed_entries TO protocol_backup_report_owner;
GRANT USAGE, CREATE ON SCHEMA protocol_backup_materialized_view
    TO protocol_backup_summary_owner, protocol_backup_report_owner;
SET ROLE protocol_backup_summary_owner;
CREATE MATERIALIZED VIEW protocol_backup_materialized_view.z_summary AS
    SELECT id, current_user::text AS summarized_by FROM protocol_backup_materialized_data.entries;
CREATE VIEW protocol_backup_materialized_view.summary_bridge AS
    SELECT id, summarized_by FROM protocol_backup_materialized_view.z_summary;
GRANT SELECT ON protocol_backup_materialized_view.summary_bridge TO protocol_backup_report_owner;
RESET ROLE;
SET ROLE protocol_backup_report_owner;
CREATE MATERIALIZED VIEW protocol_backup_materialized_view.a_report AS
    SELECT s.id, s.summarized_by, current_user::text AS reported_by
    FROM protocol_backup_materialized_view.summary_bridge s
    JOIN protocol_backup_materialized_external.allowed_entries a USING (id);
CREATE UNIQUE INDEX a_report_identity ON protocol_backup_materialized_view.a_report(id);
CREATE MATERIALIZED VIEW protocol_backup_materialized_view.never_refreshed AS
    SELECT id FROM protocol_backup_materialized_external.allowed_entries WITH NO DATA;
RESET ROLE;
SQL
    test "$(database -c 'SELECT id, summarized_by, reported_by FROM protocol_backup_materialized_view.a_report')" = \
        '1|protocol_backup_summary_owner|protocol_backup_report_owner'
    archive=$(dbadmin backup save protocol_backup_materialized_data protocol_backup_materialized_view)
    database <<'SQL' >/dev/null 2>&1
DROP SCHEMA protocol_backup_materialized_data, protocol_backup_materialized_view CASCADE;
REVOKE SELECT ON protocol_backup_materialized_external.allowed_entries FROM protocol_backup_report_owner;
SQL
    if failure=$(dbadmin backup restore - <<<"$archive" 2>&1); then
        echo 'DbAdmin unexpectedly refreshed a materialized view whose owner lost access to an external source.' >&2
        exit 1
    fi
    [[ "$failure" == *'a_report'*'SQLSTATE 42501'* ]]
    test "$(database -c "
        SELECT to_regnamespace('protocol_backup_materialized_data') IS NULL,
               to_regnamespace('protocol_backup_materialized_view') IS NULL,
               count(*) FROM protocol_backup_materialized_external.allowed_entries
    ")" = 't|t|2'

    database -c 'GRANT SELECT ON protocol_backup_materialized_external.allowed_entries TO protocol_backup_report_owner' >/dev/null
    dbadmin backup restore - <<<"$archive" >/dev/null
    test "$(database -c 'SELECT id, summarized_by FROM protocol_backup_materialized_view.z_summary')" = \
        '1|protocol_backup_summary_owner'
    test "$(database -c 'SELECT id, summarized_by, reported_by FROM protocol_backup_materialized_view.a_report')" = \
        '1|protocol_backup_summary_owner|protocol_backup_report_owner'
    test "$(database -c 'SELECT count(*) FROM protocol_backup_materialized_data.entries')" = 2
    test "$(database -c "
        SELECT relname, pg_get_userbyid(relowner), relispopulated
        FROM pg_class WHERE relnamespace = 'protocol_backup_materialized_view'::regnamespace
        AND relkind = 'm' ORDER BY relname
    ")" = $'a_report|protocol_backup_report_owner|t\nnever_refreshed|protocol_backup_report_owner|f\nz_summary|protocol_backup_summary_owner|t'
    test "$(database -c "
        SELECT i.indisvalid, i.indisunique FROM pg_index i
        WHERE i.indexrelid = 'protocol_backup_materialized_view.a_report_identity'::regclass
    ")" = 't|t'
    database <<'SQL' >/dev/null 2>&1
DROP SCHEMA protocol_backup_materialized_data, protocol_backup_materialized_view, protocol_backup_materialized_external CASCADE;
DROP ROLE protocol_backup_summary_owner, protocol_backup_report_owner;
SQL
}

check_materialized_backup_owner
echo 'PostgreSQL backup refresh used restored owners, ACLs and row policies; dependencies, dormant caches and rollback passed.'
