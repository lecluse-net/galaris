# Run after the first Rust synchronization. The predecessor matches the Python 0.3.1 catalogue.

test_connection_singleton_upgrade() {
    local action=app.connection.singleton_uniqueness
    local checksum=connection-singleton-uniqueness-v1
    local identity rejected upgraded replayed legacy_unique receipt duplicate invalid preview

    database <<'SQL' >/dev/null
INSERT INTO public.users(id,email,hashed_password,is_active)
VALUES (910000003,'connection-singleton@example.invalid','synthetic',true);
INSERT INTO public.titles(label,gender) VALUES ('Connection singleton fixture','N');
INSERT INTO public.agents(code,first_name,last_name,user_id,title_id)
SELECT 'connection_singleton_fixture','Synthetic','Migration',u.id,t.id FROM public.users u CROSS JOIN public.titles t
WHERE u.email='connection-singleton@example.invalid' AND t.label='Connection singleton fixture';
INSERT INTO public.services(code,label,description,connection_schema)
VALUES ('connection_singleton_fixture','Synthetic connection service','', '{}');
INSERT INTO public.connections(service_id,agent_id,active)
SELECT s.id,a.id,true FROM public.services s CROSS JOIN public.agents a
WHERE a.code='connection_singleton_fixture' AND s.code='connection_singleton_fixture';
INSERT INTO public.connection_params(connection_id,param_name,param_value)
SELECT c.id,'token','synthetic ciphertext' FROM public.connections c JOIN public.agents a ON c.agent_id=a.id
WHERE a.code='connection_singleton_fixture';
INSERT INTO public.connection_oauth(connection_id,"grant")
SELECT c.id,'synthetic encrypted grant' FROM public.connections c JOIN public.agents a ON c.agent_id=a.id
WHERE a.code='connection_singleton_fixture';

ALTER TABLE public.connections DROP CONSTRAINT uq_connection_agent_service RESTRICT,
    DROP CONSTRAINT ck_connection_singleton_key RESTRICT, DROP COLUMN singleton_key RESTRICT;
ALTER TABLE public.connections RENAME COLUMN service_id TO tool_id;
ALTER TABLE public.connections RENAME CONSTRAINT connections_service_id_fkey TO connections_tool_id_fkey;
ALTER INDEX public.ix_connections_service_id RENAME TO ix_connections_tool_id;
ALTER TABLE public.connections ADD CONSTRAINT uq_connection_agent_tool UNIQUE (tool_id, agent_id);
CREATE SCHEMA connection_singleton_fixture;
CREATE TABLE connection_singleton_fixture.dependent_pair (
    tool_id integer NOT NULL,
    agent_id integer NOT NULL,
    FOREIGN KEY (tool_id, agent_id) REFERENCES public.connections(tool_id, agent_id)
);
INSERT INTO connection_singleton_fixture.dependent_pair SELECT c.tool_id,c.agent_id
FROM public.connections c JOIN public.agents a ON c.agent_id=a.id WHERE a.code='connection_singleton_fixture';
SQL

    connection_singleton_identity() {
        local column=$1
        database -c "SELECT concat_ws('|','public.connections'::regclass::oid,c.id,c.$column,c.agent_id,c.active,
            p.id,p.param_value,o.\"grant\",(SELECT oid FROM pg_constraint WHERE conrelid='public.connection_params'::regclass
                AND confrelid='public.connections'::regclass AND contype='f'))
        FROM public.connections c JOIN public.agents a ON a.id=c.agent_id
        JOIN public.connection_params p ON p.connection_id=c.id JOIN public.connection_oauth o ON o.connection_id=c.id
        WHERE a.code='connection_singleton_fixture' AND p.param_name='token'"
    }
    identity=$(connection_singleton_identity tool_id)
    test -n "$identity"
    legacy_unique=$(database -c "SELECT oid,conindid FROM pg_constraint
        WHERE conrelid='public.connections'::regclass AND conname='uq_connection_agent_tool'")
    test -n "$legacy_unique"

    if rejected=$(dbadmin synchronize --mode test --dry-run 2>&1); then
        echo 'DbAdmin preview unexpectedly accepted a foreign key using the legacy unique constraint.' >&2
        return 1
    fi
    [[ "$rejected" == *'"verdict":"fatal"'* && "$rejected" == *'a foreign key depends on the legacy uniqueness'* ]]

    if rejected=$(dbadmin synchronize --mode test 2>&1); then
        echo 'DbAdmin unexpectedly removed a unique constraint referenced by a live foreign key.' >&2
        return 1
    fi
    [[ "$rejected" == *'"verdict":"fatal"'* && "$rejected" == *'a foreign key depends on the legacy uniqueness'* ]]
    test "$(connection_singleton_identity tool_id)" = "$identity"
    test "$(database -c "SELECT oid,conindid FROM pg_constraint
        WHERE conrelid='public.connections'::regclass AND conname='uq_connection_agent_tool'")" = "$legacy_unique"
    test "$(database -c 'SELECT count(*) FROM connection_singleton_fixture.dependent_pair')" = 1
    test "$(database -c "SELECT count(*) FROM information_schema.columns
        WHERE table_schema='public' AND table_name='connections' AND column_name='singleton_key'")" = 0
    database -c 'DROP TABLE connection_singleton_fixture.dependent_pair; DROP SCHEMA connection_singleton_fixture' >/dev/null

    preview=$(dbadmin synchronize --mode test --dry-run)
    [[ "$preview" == *'"verdict":"converged"'* && "$preview" == *'"schema_changed":true'* &&
        "$preview" == *"\"schema_projections\":[\"$action\",\"app.services.rename_domain\"]"* &&
        "$preview" != *'"actions":'* ]]
    test "$(connection_singleton_identity tool_id)" = "$identity"
    test "$(database -c "SELECT oid,conindid FROM pg_constraint
        WHERE conrelid='public.connections'::regclass AND conname='uq_connection_agent_tool'")" = "$legacy_unique"

    upgraded=$(dbadmin synchronize --mode test)
    [[ "$upgraded" == *'"verdict":"converged"'* && "$upgraded" == *'"schema_changed":true'* &&
        "$upgraded" == *"\"key\":\"$action\",\"phase\":\"before_expand\",\"status\":\"applied\""* &&
        "$upgraded" == *'"key":"app.services.rename_domain"'* ]]
    test "$(connection_singleton_identity service_id)" = "$identity"
    # Agenda provisions its own singleton for the same agent. Assert the
    # migration and cardinality of the specific legacy connection here.
    test "$(database -c "SELECT c.singleton_key FROM public.connections c JOIN public.agents a ON a.id=c.agent_id
        JOIN public.services s ON s.id=c.service_id
        WHERE a.code='connection_singleton_fixture' AND s.code='connection_singleton_fixture'")" = 0
    test "$(database -c "SELECT pg_get_constraintdef(oid) FROM pg_constraint
        WHERE conrelid='public.connections'::regclass AND conname='uq_connection_agent_service'")" = 'UNIQUE (service_id, agent_id, singleton_key)'

    database <<'SQL' >/dev/null
INSERT INTO public.connections(service_id,agent_id,active,singleton_key)
SELECT s.id,a.id,false,NULL FROM public.services s CROSS JOIN public.agents a CROSS JOIN generate_series(1,2)
WHERE a.code='connection_singleton_fixture' AND s.code='connection_singleton_fixture';
SQL
    test "$(database -c "SELECT count(*) FILTER (WHERE c.singleton_key IS NULL), count(*) FILTER (WHERE c.singleton_key=0)
        FROM public.connections c JOIN public.agents a ON a.id=c.agent_id
        JOIN public.services s ON s.id=c.service_id
        WHERE a.code='connection_singleton_fixture' AND s.code='connection_singleton_fixture'")" = '2|1'
    if duplicate=$(database -c "INSERT INTO public.connections(service_id,agent_id,active)
        SELECT s.id,a.id,false FROM public.services s CROSS JOIN public.agents a
        WHERE a.code='connection_singleton_fixture' AND s.code='connection_singleton_fixture'" 2>&1); then
        echo 'DbAdmin unexpectedly allowed duplicate singleton connections.' >&2
        return 1
    fi
    [[ "$duplicate" == *'uq_connection_agent_service'* ]]
    if invalid=$(database -c "INSERT INTO public.connections(service_id,agent_id,active,singleton_key)
        SELECT s.id,a.id,false,1 FROM public.services s CROSS JOIN public.agents a
        WHERE a.code='connection_singleton_fixture' AND s.code='connection_singleton_fixture'" 2>&1); then
        echo 'DbAdmin unexpectedly allowed a singleton key other than zero or NULL.' >&2
        return 1
    fi
    [[ "$invalid" == *'ck_connection_singleton_key'* ]]

    receipt=$(database -c "SELECT concat_ws('|',phase,checksum,status,attempts,finished_at IS NOT NULL)
        FROM public.dbadmin_actions WHERE key='$action'")
    test "$receipt" = "before_expand|$checksum|applied|1|t"
    replayed=$(dbadmin synchronize --mode test)
    [[ "$replayed" == *'"verdict":"converged"'* && "$replayed" == *'"schema_changed":false'* && "$replayed" != *"$action"* ]]
    test "$(connection_singleton_identity service_id)" = "$identity"
    test "$(database -c "SELECT concat_ws('|',phase,checksum,status,attempts,finished_at IS NOT NULL)
        FROM public.dbadmin_actions WHERE key='$action'")" = "$receipt"

    database <<'SQL' >/dev/null
DELETE FROM public.connections WHERE agent_id=(SELECT id FROM public.agents WHERE code='connection_singleton_fixture');
DELETE FROM public.services WHERE code='connection_singleton_fixture';
DELETE FROM public.agents WHERE code='connection_singleton_fixture';
DELETE FROM public.users WHERE email='connection-singleton@example.invalid';
DELETE FROM public.titles WHERE label='Connection singleton fixture';
SQL
    echo 'PostgreSQL connection singleton migration preserves data and identities and protects legacy dependencies.'
}

test_connection_singleton_upgrade
unset -f test_connection_singleton_upgrade connection_singleton_identity
