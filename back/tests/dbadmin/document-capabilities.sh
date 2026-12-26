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
    local preview upgraded retained
    local restore_key=app.document.role_capabilities_restore
    local preserve_key=app.document.role_capabilities_preserve
    database <<'SQL' >/dev/null
DROP TABLE public.document_urls;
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
    test "$(document_fixture_grants document_fixture_reader)" = DOCUMENT_ACCESS
    test "$(document_fixture_grants document_fixture_editor)" = DOCUMENT_ASSIGN_ALL_USERS,DOCUMENT_EDIT
    test "$(document_fixture_grants document_fixture_administrator)" = DOCUMENT_ADMIN
    test -z "$(document_fixture_grants document_fixture_unrelated)"
    database -c 'DROP EVENT TRIGGER document_capability_fixture_retire;
        DROP SCHEMA document_capability_fixture CASCADE' >/dev/null 2>&1

    # A repaired table must not regrant permissions revoked after completion.
    database <<'SQL' >/dev/null
DELETE FROM public.role_privileges rp USING public.roles r, public.privileges p
WHERE rp.role_id=r.id AND rp.privilege_id=p.id
  AND r.code='document_fixture_reader' AND p.code='DOCUMENT_ACCESS';
DROP TABLE public.document_urls;
SQL
    retained=$(dbadmin synchronize --mode test)
    [[ "$retained" == *'"verdict":"converged"'* && "$retained" == *'"schema_changed":true'* ]]
    test -z "$(document_fixture_grants document_fixture_reader)"

    database <<'SQL' >/dev/null
DELETE FROM public.roles WHERE code IN
    ('document_fixture_reader','document_fixture_editor','document_fixture_administrator','document_fixture_unrelated');
SQL
    echo 'PostgreSQL Document capabilities preserved across the historical split and respected later revocations.'
}

test_document_capability_upgrade
unset -f test_document_capability_upgrade document_fixture_grants
