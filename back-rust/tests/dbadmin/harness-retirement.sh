# Run on the disposable Rust DbAdmin database. These are synthetic legacy rows.
test_harness_retirement() {
    local sync preview
    database <<'SQL' >/dev/null
INSERT INTO public.titles(label,gender) VALUES ('Harness retirement fixture','N');
INSERT INTO public.users(email,hashed_password,is_active) VALUES ('harness-retirement@example.invalid','synthetic',true);
INSERT INTO public.agents(code,first_name,last_name,title_id,agent_driver,user_id)
SELECT fixture.code,'Synthetic','Retirement',t.id,fixture.driver,u.id
FROM public.titles t CROSS JOIN public.users u CROSS JOIN (VALUES
    ('retirement-managed','openai_messages'),
    ('retirement-embedded','claude_embedded'),
    ('retirement-external','openai_messages')
) fixture(code,driver)
WHERE t.label='Harness retirement fixture' AND u.email='harness-retirement@example.invalid';

CREATE TABLE public.hermes_agent_configs (
    agent_id integer PRIMARY KEY REFERENCES public.agents(id) ON DELETE CASCADE,
    config text
);
INSERT INTO public.hermes_agent_configs
SELECT id,'synthetic-legacy-config' FROM public.agents WHERE code='retirement-managed';

CREATE TABLE public.hermes_session_bindings (
    id serial PRIMARY KEY,
    agent_id integer NOT NULL REFERENCES public.agents(id) ON DELETE CASCADE,
    scope_hash varchar(64) NOT NULL,
    session_id varchar(256) NOT NULL,
    CONSTRAINT uq_hermes_session_binding_scope UNIQUE (agent_id, scope_hash)
);
CREATE INDEX ix_hermes_session_bindings_agent_id ON public.hermes_session_bindings(agent_id);
CREATE INDEX ix_hermes_session_bindings_id ON public.hermes_session_bindings(id);
INSERT INTO public.hermes_session_bindings(agent_id,scope_hash,session_id)
SELECT id,'synthetic-scope','synthetic-legacy-session' FROM public.agents WHERE code='retirement-managed';

INSERT INTO public.harnesses(id,name,provider_code,driver_code,enabled)
VALUES ('91100000-0000-0000-0000-000000000001','Synthetic external endpoint',
    'openai_messages','openai_messages',true);
UPDATE public.agents SET work_harness_id='91100000-0000-0000-0000-000000000001'
WHERE code='retirement-external';

INSERT INTO public.agent_harnesses(id,agent_id,harness_id,provider_code,lifecycle_status,provider_metadata)
SELECT gen_random_uuid(),id,work_harness_id,
    CASE code WHEN 'retirement-managed' THEN 'codex'
              WHEN 'retirement-embedded' THEN 'deepseek_harness' ELSE 'openai_messages' END,
    CASE code WHEN 'retirement-managed' THEN 'ready' ELSE 'deprovisioning' END,
    CASE code WHEN 'retirement-embedded' THEN '{"target_internal":true}'::jsonb
              WHEN 'retirement-external' THEN '{"previous_provider_code":"hermes"}'::jsonb ELSE '{}'::jsonb END
FROM public.agents WHERE code IN ('retirement-managed','retirement-embedded','retirement-external');
SQL

    preview=$(dbadmin synchronize --mode test --dry-run)
    [[ "$preview" == *'"schema_changed":true'* ]] || { printf '%s\n' "$preview" >&2; return 1; }
    test "$(database -c 'SELECT config FROM public.hermes_agent_configs')" = synthetic-legacy-config
    test "$(database -c "SELECT to_regnamespace('galaris_retired_harnesses') IS NULL")" = t

    sync=$(dbadmin synchronize --mode test)
    [[ "$sync" == *'"verdict":"converged"'* && "$sync" == *'app.harnesses.archive_hermes'* ]] ||
        { printf '%s\n' "$sync" >&2; return 1; }
    test "$(database -c "SELECT to_regclass('public.hermes_agent_configs') IS NULL
                             AND to_regclass('public.hermes_session_bindings') IS NULL")" = t
    test "$(database -c 'SELECT config FROM galaris_retired_harnesses.hermes_agent_configs')" = synthetic-legacy-config
    test "$(database -c 'SELECT session_id FROM galaris_retired_harnesses.hermes_session_bindings')" = synthetic-legacy-session
    test "$(database -c "SELECT string_agg(a.agent_driver || ':' || COALESCE(h.lifecycle_status,'none'),',' ORDER BY a.code)
        FROM public.agents a LEFT JOIN public.agent_harnesses h ON h.agent_id=a.id
        WHERE a.code IN ('retirement-managed','retirement-embedded','retirement-external')")" = \
        'claude_embedded:none,openai_messages:ready,internal:none'

    sync=$(dbadmin synchronize --mode test)
    [[ "$sync" == *'"verdict":"converged"'* ]]
    test "$(database -c 'SELECT count(*) FROM galaris_retired_harnesses.hermes_agent_configs')" = 1
    database -c "DELETE FROM public.connections WHERE agent_id IN (
            SELECT id FROM public.agents WHERE code IN ('retirement-managed','retirement-embedded','retirement-external'));
        DELETE FROM public.agents WHERE code IN ('retirement-managed','retirement-embedded','retirement-external');
        DELETE FROM public.harnesses WHERE id='91100000-0000-0000-0000-000000000001';
        DELETE FROM public.titles WHERE label='Harness retirement fixture';
        DELETE FROM public.users WHERE email='harness-retirement@example.invalid';
        DROP SCHEMA galaris_retired_harnesses CASCADE;" >/dev/null
    printf '%s\n' 'PASS: retired harness assignments converged and legacy tables were archived'
}

test_harness_retirement
