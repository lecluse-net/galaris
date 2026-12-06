# Sourced after the first Rust synchronization on the disposable PostgreSQL instance.
document_fixture_grants() {
    database -v fixture_role="$1" <<'SQL'
SELECT coalesce(string_agg(p.code, ',' ORDER BY p.code), '')
FROM public.roles r
JOIN public.role_privileges rp ON rp.role_id = r.id
JOIN public.privileges p ON p.id = rp.privilege_id
WHERE r.code = :'fixture_role' AND p.code LIKE 'DOCUMENT_%';
SQL
}

test_document_capability_upgrade() {
    local preview upgraded recovery retained rejected
    local restore_key=app.document.role_capabilities_restore
    local preserve_key=app.document.role_capabilities_preserve
    local checksum=preserve-equivalent-document-role-capabilities-v1
    database <<'SQL' >/dev/null
DROP TABLE public.document_urls;
DROP TABLE galaris_migration.document_role_capabilities;
DELETE FROM public.dbadmin_actions WHERE key IN
    ('app.document.role_capabilities_preserve', 'app.document.role_capabilities_restore');
DELETE FROM public.privileges
WHERE code IN ('DOCUMENT_ACCESS','DOCUMENT_EDIT','DOCUMENT_ADMIN','DOCUMENT_ASSIGN_ALL_USERS');
INSERT INTO public.privileges (code, display_name) VALUES ('MEMORY_ASSIGN_ALL_USERS', 'Synthetic legacy right');
INSERT INTO public.roles (code, display_name) VALUES
    ('document_fixture_reader', 'Synthetic legacy reader'),
    ('document_fixture_editor', 'Synthetic legacy editor'),
    ('document_fixture_administrator', 'Synthetic legacy administrator'),
    ('document_fixture_unrelated', 'Synthetic unrelated role');
INSERT INTO public.role_privileges (role_id, privilege_id)
SELECT r.id, p.id
FROM (VALUES
    ('document_fixture_reader','MEMORY_ACCESS'),
    ('document_fixture_editor','MEMORY_EDIT'),
    ('document_fixture_editor','MEMORY_ASSIGN_ALL_USERS'),
    ('document_fixture_administrator','MEMORY_ADMIN'),
    ('document_fixture_unrelated','MEMORY_CONFIG_ACCESS')
) AS expected(role, privilege)
JOIN public.roles r ON r.code = expected.role
JOIN public.privileges p ON p.code = expected.privilege;

-- Retire one legacy right at the expansion boundary, after the preservation phase.
CREATE SCHEMA document_capability_fixture;
CREATE FUNCTION document_capability_fixture.retire_legacy_right() RETURNS event_trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF EXISTS (
        SELECT FROM pg_event_trigger_ddl_commands()
        WHERE schema_name = 'public' AND objid = to_regclass('public.document_urls')
    ) THEN
        DELETE FROM public.privileges WHERE code = 'MEMORY_ASSIGN_ALL_USERS';
    END IF;
END;
$$;
CREATE EVENT TRIGGER document_capability_fixture_retire ON ddl_command_end
WHEN TAG IN ('CREATE TABLE')
EXECUTE FUNCTION document_capability_fixture.retire_legacy_right();
SQL
    preview=$(dbadmin synchronize --mode test --dry-run)
    [[ "$preview" == *'"schema_changed":true'* && "$preview" != *'"actions":'* ]]
    test "$(database -c "SELECT to_regclass('public.document_urls') IS NULL
        AND to_regclass('galaris_migration.document_role_capabilities') IS NULL
        AND EXISTS(SELECT FROM public.privileges WHERE code='MEMORY_ASSIGN_ALL_USERS')")" = t

    upgraded=$(dbadmin synchronize --mode test)
    [[ "$upgraded" == *'"verdict":"converged"'* &&
       "$upgraded" == *"\"key\":\"$preserve_key\",\"phase\":\"before_expand\",\"status\":\"applied\""* &&
       "$upgraded" == *"\"key\":\"$restore_key\",\"phase\":\"after_dataset\",\"status\":\"applied\""* ]]
    test "$(database -c "SELECT to_regclass('public.document_urls') IS NOT NULL
        AND NOT EXISTS(SELECT FROM public.privileges WHERE code='MEMORY_ASSIGN_ALL_USERS')")" = t
    test "$(database -c "SELECT count(*) FROM public.dbadmin_actions a
        JOIN public.dbadmin_action_revisions r ON r.action_key=a.key AND r.checksum=a.checksum
        WHERE a.key IN ('$preserve_key','$restore_key') AND a.checksum='$checksum'
            AND a.status='applied' AND a.finished_at IS NOT NULL AND r.required")" = 2
    test "$(document_fixture_grants document_fixture_reader)" = DOCUMENT_ACCESS
    test "$(document_fixture_grants document_fixture_editor)" = DOCUMENT_ASSIGN_ALL_USERS,DOCUMENT_EDIT
    test "$(document_fixture_grants document_fixture_administrator)" = DOCUMENT_ADMIN
    test -z "$(document_fixture_grants document_fixture_unrelated)"
    database -c 'DROP EVENT TRIGGER document_capability_fixture_retire;
        DROP SCHEMA document_capability_fixture CASCADE' >/dev/null 2>&1

    # Resume a recorded Python-compatible unfinished operation without a schema delta.
    database <<'SQL' >/dev/null
DELETE FROM public.role_privileges rp USING public.roles r, public.privileges p
WHERE rp.role_id=r.id AND rp.privilege_id=p.id
  AND r.code='document_fixture_editor' AND p.code='DOCUMENT_EDIT';
UPDATE public.dbadmin_actions SET status='failed',finished_at=NULL
WHERE key='app.document.role_capabilities_restore';
SQL
    recovery=$(dbadmin synchronize --mode test)
    [[ "$recovery" == *'"schema_changed":false'* &&
       "$recovery" == *"\"key\":\"$restore_key\",\"phase\":\"after_dataset\",\"status\":\"applied\""* &&
       "$recovery" != *"$preserve_key"* ]]
    test "$(document_fixture_grants document_fixture_editor)" = DOCUMENT_ASSIGN_ALL_USERS,DOCUMENT_EDIT

    # A repaired table must not regrant permissions revoked after completion.
    database <<'SQL' >/dev/null
DELETE FROM public.role_privileges rp USING public.roles r, public.privileges p
WHERE rp.role_id=r.id AND rp.privilege_id=p.id
  AND r.code='document_fixture_reader' AND p.code='DOCUMENT_ACCESS';
DROP TABLE public.document_urls;
SQL
    retained=$(dbadmin synchronize --mode test)
    [[ "$retained" == *'"verdict":"converged"'* && "$retained" == *'"schema_changed":true'* &&
       "$retained" != *"$restore_key"* && "$retained" != *"$preserve_key"* ]]
    test -z "$(document_fixture_grants document_fixture_reader)"

    database <<'SQL' >/dev/null
ALTER TABLE galaris_migration.document_role_capabilities RENAME TO document_capability_fixture_saved;
UPDATE public.dbadmin_actions SET status='deferred',finished_at=NULL
WHERE key='app.document.role_capabilities_restore';
SQL
    if rejected=$(dbadmin synchronize --mode test 2>&1); then
        echo 'DbAdmin restored Document capabilities without a complete archive.' >&2
        return 1
    fi
    [[ "$rejected" == *'"verdict":"fatal"'* && "$rejected" == *'Document role capability archive is missing'* ]]
    test -z "$(document_fixture_grants document_fixture_reader)"

    database <<'SQL' >/dev/null
ALTER TABLE public.role_privileges RENAME TO document_capability_fixture_grants;
UPDATE public.dbadmin_actions SET status='failed',finished_at=NULL
WHERE key='app.document.role_capabilities_preserve';
SQL
    if rejected=$(dbadmin synchronize --mode test 2>&1); then
        echo 'DbAdmin treated a damaged legacy authorization schema as an empty database.' >&2
        return 1
    fi
    [[ "$rejected" == *'"verdict":"fatal"'* && "$rejected" == *'requires a complete legacy authorization schema'* ]]
    test "$(database -c "SELECT to_regclass('public.role_privileges') IS NULL
        AND to_regclass('galaris_migration.document_role_capabilities') IS NULL")" = t
    database <<'SQL' >/dev/null
ALTER TABLE public.document_capability_fixture_grants RENAME TO role_privileges;
ALTER TABLE galaris_migration.document_capability_fixture_saved RENAME TO document_role_capabilities;
UPDATE public.dbadmin_actions SET status='applied',finished_at=clock_timestamp()
WHERE key IN ('app.document.role_capabilities_preserve','app.document.role_capabilities_restore');
DELETE FROM galaris_migration.document_role_capabilities archived USING public.roles r
WHERE archived.role_id=r.id AND r.code IN
    ('document_fixture_reader','document_fixture_editor','document_fixture_administrator','document_fixture_unrelated');
DELETE FROM public.roles WHERE code IN
    ('document_fixture_reader','document_fixture_editor','document_fixture_administrator','document_fixture_unrelated');
SQL
    echo 'PostgreSQL Document capabilities preserved across the historical split and respected later revocations.'
}

test_document_capability_upgrade
unset -f test_document_capability_upgrade document_fixture_grants
