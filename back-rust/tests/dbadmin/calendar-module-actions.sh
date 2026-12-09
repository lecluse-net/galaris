# Run inside the DbAdmin PostgreSQL test harness with its database and compose helpers.

database -c 'CREATE DATABASE rust_calendar_legacy' >/dev/null
calendar_legacy_database() {
    database -d rust_calendar_legacy "$@"
}
calendar_legacy_dbadmin() {
    "${compose[@]}" exec -T -e POSTGRES_DB=rust_calendar_legacy backend galaris-backend dbadmin "$@"
}

calendar_legacy_first=$(calendar_legacy_dbadmin synchronize --mode test)
[[ "$calendar_legacy_first" == *'"verdict":"converged"'* && "$calendar_legacy_first" != *'"app.calendar.archive_legacy_agendas"'* ]]
calendar_legacy_database <<'SQL' >/dev/null 2>&1
ALTER TABLE public.work RENAME TO tasks;
-- Keep the Python column/index paired with the Task table. A native work_id
-- pointing at the renamed table is not a historical Memory source.
ALTER TABLE public.memory_usages RENAME COLUMN work_id TO task_id;
ALTER INDEX public.ix_memory_usages_work_id RENAME TO ix_memory_usages_task_id;
DROP TABLE public.calendar_actions, public.calendar_event_exceptions, public.calendar_event_revisions,
    public.calendar_events, public.calendar_occurrences, public.calendar_projection_windows,
    public.calendar_sync_operations, public.calendar_sync_runs, public.calendar_triggers, public.calendar_feeds CASCADE;
CREATE ROLE calendar_v031_fixture_reader NOLOGIN;
ALTER DEFAULT PRIVILEGES GRANT USAGE ON SCHEMAS TO calendar_v031_fixture_reader;

CREATE TABLE public.calendar_feeds (
    id serial PRIMARY KEY,
    connection_id integer NOT NULL REFERENCES public.connections(id) ON DELETE CASCADE,
    label varchar(200) NOT NULL,
    owner_label varchar(200),
    access_mode varchar(16) NOT NULL DEFAULT 'read',
    url_encrypted text NOT NULL,
    username_encrypted text,
    password_encrypted text,
    active boolean NOT NULL DEFAULT true,
    trigger_on_start boolean NOT NULL DEFAULT true,
    trigger_on_alarm boolean NOT NULL DEFAULT true,
    action_kind varchar(16) NOT NULL DEFAULT 'task',
    process_workflow_id varchar(255),
    action_instructions text,
    cached_ical_encrypted text,
    last_synced_at timestamptz,
    last_checked_at timestamptz,
    last_error varchar(500),
    created_at timestamptz NOT NULL DEFAULT now(),
    created_by integer REFERENCES public.users(id) ON DELETE SET NULL,
    updated_at timestamptz,
    updated_by integer REFERENCES public.users(id) ON DELETE SET NULL,
    deleted_at timestamptz,
    deleted_by integer REFERENCES public.users(id) ON DELETE SET NULL,
    CONSTRAINT ck_calendar_feed_access_mode CHECK
        (access_mode::text = ANY (ARRAY[('read'::varchar)::text, ('write'::varchar)::text])),
    CONSTRAINT ck_calendar_feed_action_kind CHECK
        (action_kind::text = ANY (ARRAY[('task'::varchar)::text, ('process'::varchar)::text])),
    CONSTRAINT ck_calendar_feed_process_target CHECK (action_kind <> 'process' OR process_workflow_id IS NOT NULL)
);
CREATE INDEX ix_calendar_feeds_connection_id ON public.calendar_feeds (connection_id);
CREATE INDEX ix_calendar_feeds_active ON public.calendar_feeds (active);
CREATE INDEX ix_calendar_feeds_due ON public.calendar_feeds (active,last_checked_at);
CREATE TABLE public.calendar_triggers (
    id uuid PRIMARY KEY,
    calendar_id integer NOT NULL REFERENCES public.calendar_feeds(id) ON DELETE CASCADE,
    fingerprint varchar(64) NOT NULL,
    trigger_kind varchar(16) NOT NULL,
    event_uid varchar(255) NOT NULL,
    occurrence_at timestamptz NOT NULL,
    task_id uuid REFERENCES public.tasks(id) ON DELETE SET NULL,
    process_run_id uuid REFERENCES public.process_runs(id) ON DELETE SET NULL,
    status varchar(16) NOT NULL DEFAULT 'pending',
    error_message varchar(500),
    dispatch_encrypted text,
    lease_token uuid,
    lease_expires_at timestamptz,
    created_at timestamptz NOT NULL DEFAULT now(),
    completed_at timestamptz,
    CONSTRAINT uq_calendar_trigger_fingerprint UNIQUE (calendar_id,fingerprint),
    CONSTRAINT ck_calendar_trigger_kind CHECK
        (trigger_kind::text = ANY (ARRAY[('start'::varchar)::text, ('alarm'::varchar)::text])),
    CONSTRAINT ck_calendar_trigger_status CHECK
        (status::text = ANY (ARRAY[('pending'::varchar)::text, ('success'::varchar)::text, ('error'::varchar)::text]))
);
CREATE INDEX ix_calendar_triggers_calendar_id ON public.calendar_triggers (calendar_id);
CREATE INDEX ix_calendar_triggers_calendar_created ON public.calendar_triggers (calendar_id,created_at);

WITH fixture_user AS (
    INSERT INTO public.users (id,email,hashed_password,is_active)
    VALUES (910000004,'legacy-calendar-owner@example.invalid','synthetic',true)
    RETURNING id
), fixture_title AS (
    INSERT INTO public.titles (label,gender) VALUES ('Calendar migration fixture','N')
    RETURNING id
), fixture_agent AS (
    INSERT INTO public.agents (id,user_id,title_id,first_name,last_name,code)
    SELECT seeded.id,fixture_user.id,fixture_title.id,'Calendar','Fixture',seeded.code
    FROM fixture_user CROSS JOIN fixture_title
    CROSS JOIN (VALUES (7310,'calendar-v031-fixture'), (7311,'calendar-v031-other-agent')) AS seeded(id,code)
    RETURNING id
), fixture_service AS (
    INSERT INTO public.services (code,label,description,connection_schema)
    VALUES ('legacy-calendar-fixture','Synthetic legacy service','Synthetic fixture','{}')
    RETURNING id
), fixture_connection AS (
    INSERT INTO public.connections (service_id,agent_id,active)
    SELECT fixture_service.id,fixture_agent.id,true FROM fixture_service CROSS JOIN fixture_agent
    WHERE fixture_agent.id=7310
    RETURNING id
)
INSERT INTO public.calendar_feeds (id,connection_id,label,owner_label,access_mode,url_encrypted,
    username_encrypted,password_encrypted,trigger_on_start,trigger_on_alarm,action_instructions,
    cached_ical_encrypted,last_synced_at,last_checked_at,created_by)
SELECT 7320,fixture_connection.id,'Synthetic calendar 0.3.1','Fixture owner','write','fixture-url-ciphertext',
    'fixture-user-ciphertext','fixture-password-ciphertext',true,false,'Legacy synthetic action',
    'fixture-ical-ciphertext','2026-01-14 08:00:00+00','2026-01-14 08:02:00+00',fixture_user.id
FROM fixture_connection CROSS JOIN fixture_user;
INSERT INTO public.calendar_triggers (
    id,calendar_id,fingerprint,trigger_kind,event_uid,occurrence_at,status,error_message,dispatch_encrypted,completed_at
)
SELECT '00000000-0000-4000-8000-000000003031'::uuid,id,repeat('a',64),'alarm','fixture-event-id',
    '2026-01-14 09:00:00+00','error','Synthetic earlier dispatch error','fixture-dispatch-ciphertext',
    '2026-01-14 09:01:00+00' FROM public.calendar_feeds;
SQL

calendar_legacy_key=app.calendar.archive_legacy_agendas
calendar_legacy_oid=$(calendar_legacy_database -c "SELECT 'public.calendar_triggers'::regclass::oid")
calendar_legacy_rows() {
    local schema=$1 table=$2
    calendar_legacy_database -c "SELECT to_jsonb(row) FROM $schema.$table AS row ORDER BY id"
}
calendar_legacy_blocked() {
    local expected=$1 result
    if result=$(calendar_legacy_dbadmin synchronize --mode test 2>&1); then
        echo 'DbAdmin unexpectedly accepted an unsupported legacy calendar migration.' >&2
        return 1
    fi
    if [[ "$result" != *'"verdict":"fatal"'* || "$result" != *"$expected"* ]]; then
        printf 'Unexpected Calendar migration failure.\n%s\n' "$result" >&2
        return 1
    fi
    test "$(calendar_legacy_database -c "SELECT to_regnamespace('dbadmin_calendar_legacy') IS NULL
        AND NOT EXISTS (SELECT FROM public.dbadmin_actions WHERE key='$calendar_legacy_key')")" = t
    test "$(calendar_legacy_database -c "SELECT 'public.calendar_triggers'::regclass::oid")" = "$calendar_legacy_oid"
}

calendar_legacy_feeds=$(calendar_legacy_rows public calendar_feeds)
calendar_legacy_receipts=$(calendar_legacy_rows public calendar_triggers)
calendar_legacy_preview=$(calendar_legacy_dbadmin synchronize --mode test --dry-run)
[[ "$calendar_legacy_preview" == *'"verdict":"converged"'* &&
   "$calendar_legacy_preview" == *"\"schema_projections\":[\"$calendar_legacy_key\",\"app.work.rename_persisted_domain\"]"* &&
   "$calendar_legacy_preview" != *'"actions":'* ]]
test "$(calendar_legacy_database -c "SELECT to_regnamespace('dbadmin_calendar_legacy') IS NULL
    AND NOT EXISTS (SELECT FROM public.dbadmin_actions WHERE key='$calendar_legacy_key')")" = t
test "$(calendar_legacy_rows public calendar_feeds)" = "$calendar_legacy_feeds"
test "$(calendar_legacy_rows public calendar_triggers)" = "$calendar_legacy_receipts"
calendar_legacy_blocked 'cannot preserve write access for 1 feed(s) or automatic actions for 1 feed(s)'
test "$(calendar_legacy_rows public calendar_feeds)" = "$calendar_legacy_feeds"
test "$(calendar_legacy_rows public calendar_triggers)" = "$calendar_legacy_receipts"

calendar_legacy_database -c "UPDATE public.calendar_feeds SET access_mode='read', trigger_on_start=false, action_instructions=NULL" >/dev/null
calendar_legacy_feeds=$(calendar_legacy_rows public calendar_feeds)
calendar_legacy_blocked 'cannot preserve the execution of 1 unfinished trigger(s)'
test "$(calendar_legacy_rows public calendar_feeds)" = "$calendar_legacy_feeds"
test "$(calendar_legacy_rows public calendar_triggers)" = "$calendar_legacy_receipts"

calendar_legacy_database <<'SQL' >/dev/null
INSERT INTO public.tasks (id,label,status,ai,cost)
VALUES ('00000000-0000-4000-8000-000000003032','Completed legacy calendar Task','SUCCESS',true,0);
UPDATE public.calendar_triggers
SET status='success', error_message=NULL, task_id='00000000-0000-4000-8000-000000003032';
CREATE INDEX external_calendar_instructions ON public.calendar_feeds (action_instructions);
SQL
calendar_legacy_receipts=$(calendar_legacy_rows public calendar_triggers)
calendar_legacy_blocked 'cannot retire columns used by index external_calendar_instructions'
test "$(calendar_legacy_database -c "SELECT to_regclass('public.external_calendar_instructions') IS NOT NULL")" = t
test "$(calendar_legacy_rows public calendar_feeds)" = "$calendar_legacy_feeds"
test "$(calendar_legacy_rows public calendar_triggers)" = "$calendar_legacy_receipts"
calendar_legacy_database -c 'DROP INDEX public.external_calendar_instructions' >/dev/null

# These definitions keep their historical names but alter their semantics.
calendar_legacy_database <<'SQL' >/dev/null
ALTER TABLE public.calendar_feeds DROP CONSTRAINT ck_calendar_feed_access_mode,
    ADD CONSTRAINT ck_calendar_feed_access_mode CHECK (access_mode = 'read');
ALTER TABLE public.calendar_triggers DROP CONSTRAINT ck_calendar_trigger_status,
    ADD CONSTRAINT ck_calendar_trigger_status CHECK (status IN ('pending','success'));
SQL
calendar_legacy_blocked 'unexpected definition of public.calendar_feeds.ck_calendar_feed_access_mode'
calendar_legacy_database -c "ALTER TABLE public.calendar_feeds DROP CONSTRAINT ck_calendar_feed_access_mode,
    ADD CONSTRAINT ck_calendar_feed_access_mode CHECK (access_mode IN ('read','write'))" >/dev/null
calendar_legacy_blocked 'unexpected definition of public.calendar_triggers.ck_calendar_trigger_status'
calendar_legacy_database -c "ALTER TABLE public.calendar_triggers DROP CONSTRAINT ck_calendar_trigger_status,
    ADD CONSTRAINT ck_calendar_trigger_status CHECK (status IN ('pending','success','error'))" >/dev/null
test "$(calendar_legacy_rows public calendar_feeds)" = "$calendar_legacy_feeds"
test "$(calendar_legacy_rows public calendar_triggers)" = "$calendar_legacy_receipts"

# Python 0.3.1 persists the Task before acknowledging the Calendar receipt.
# The fixture UUIDs are standard UUIDv5 values for the historical namespace.
calendar_legacy_database <<'SQL' >/dev/null
INSERT INTO public.calendar_triggers (id,calendar_id,fingerprint,trigger_kind,event_uid,occurrence_at,status,dispatch_encrypted)
VALUES ('00000000-0000-4000-8000-000000003033',7320,repeat('b',64),'alarm','fixture-pending',
        '2026-01-14 09:30:00+00','pending','fixture-lost-receipt-ciphertext'),
       ('00000000-0000-4000-8000-000000003035',7320,repeat('c',64),'start','fixture-retry',
        '2026-01-14 10:00:00+00','error','fixture-retry-ciphertext');
INSERT INTO public.tasks (id,agent_id,label,status,ai,cost,data) VALUES
    ('9fcd449b-6096-5436-bb96-a601e9483d55',7311,'Fixture pending Calendar Task','CREATE',true,0,
     '{"calendar_trigger_id":"00000000-0000-4000-8000-000000003033","calendar_id":7320,"trigger_kind":"alarm","event":{"uid":"fixture-pending"}}'),
    ('00000000-0000-4000-8000-000000003034',7310,'Fixture retry Calendar Task','ERROR',true,0,
     '{"calendar_trigger_id":"00000000-0000-4000-8000-000000003035","calendar_id":7320,"trigger_kind":"start","event":{"uid":"fixture-retry"}}');
INSERT INTO public.memory_items(id,owner_agent_id,resource_id,content_hash)
VALUES ('00000000-0000-4000-8000-000000003037',7310,'calendar-legacy-fixture',repeat('0',64));
INSERT INTO public.memory_usages(id,item_id,agent_id,task_id,access_kind)
VALUES ('00000000-0000-4000-8000-000000003038','00000000-0000-4000-8000-000000003037',7310,
        '9fcd449b-6096-5436-bb96-a601e9483d55','read');
SQL
calendar_legacy_receipts=$(calendar_legacy_rows public calendar_triggers)
calendar_legacy_tasks=$(calendar_legacy_rows public tasks)
calendar_legacy_blocked 'cannot preserve the execution of 2 unfinished trigger(s)'
test "$(calendar_legacy_rows public calendar_triggers)" = "$calendar_legacy_receipts"
test "$(calendar_legacy_rows public tasks)" = "$calendar_legacy_tasks"

calendar_legacy_database <<'SQL' >/dev/null
UPDATE public.tasks SET agent_id=7310 WHERE id='9fcd449b-6096-5436-bb96-a601e9483d55';
UPDATE public.tasks SET id='86a701f6-d598-500a-93e7-f4d0dcd11887'
WHERE id='00000000-0000-4000-8000-000000003034';
SQL
calendar_legacy_tasks=$(calendar_legacy_rows public tasks)
calendar_legacy_blocked 'cannot preserve the execution of 1 unfinished trigger(s)'
test "$(calendar_legacy_rows public calendar_triggers)" = "$calendar_legacy_receipts"
test "$(calendar_legacy_rows public tasks)" = "$calendar_legacy_tasks"

calendar_legacy_database <<'SQL' >/dev/null
UPDATE public.tasks SET status='SUCCESS' WHERE id='9fcd449b-6096-5436-bb96-a601e9483d55';
UPDATE public.calendar_triggers
SET task_id='86a701f6-d598-500a-93e7-f4d0dcd11887',
    lease_token='00000000-0000-4000-8000-000000003036', lease_expires_at='2026-01-14 10:05:00+00'
WHERE id='00000000-0000-4000-8000-000000003035';
SQL
calendar_legacy_receipts=$(calendar_legacy_rows public calendar_triggers)
calendar_legacy_tasks=$(calendar_legacy_rows public tasks)
calendar_legacy_blocked 'cannot preserve the execution of 1 unfinished trigger(s)'
test "$(calendar_legacy_rows public calendar_triggers)" = "$calendar_legacy_receipts"
test "$(calendar_legacy_rows public tasks)" = "$calendar_legacy_tasks"

calendar_legacy_database <<'SQL' >/dev/null
UPDATE public.calendar_triggers SET lease_token=NULL, lease_expires_at=NULL
WHERE id='00000000-0000-4000-8000-000000003035';
INSERT INTO public.dbadmin_actions (key,phase,checksum,status)
VALUES ('app.calendar.archive_legacy_agendas','before_expand','calendar-0.3.1-read-only-feeds-and-completed-receipts-v1','deferred');
SQL
calendar_legacy_receipts=$(calendar_legacy_rows public calendar_triggers)

calendar_legacy_upgrade=$(calendar_legacy_dbadmin synchronize --mode test)
[[ "$calendar_legacy_upgrade" == *'"verdict":"converged"'* &&
   "$calendar_legacy_upgrade" == *"\"key\":\"$calendar_legacy_key\",\"phase\":\"before_expand\",\"status\":\"applied\""* ]]
test "$(calendar_legacy_rows dbadmin_calendar_legacy calendar_feeds)" = "$calendar_legacy_feeds"
test "$(calendar_legacy_rows dbadmin_calendar_legacy calendar_triggers)" = "$calendar_legacy_receipts"
test "$(calendar_legacy_rows public work)" = "$calendar_legacy_tasks"
test "$(calendar_legacy_database -c "SELECT work_id FROM public.memory_usages
    WHERE id='00000000-0000-4000-8000-000000003038'")" = '9fcd449b-6096-5436-bb96-a601e9483d55'
calendar_legacy_admissions=$(calendar_legacy_database -c "SELECT trigger_id, task_id
    FROM dbadmin_calendar_legacy.calendar_task_admissions ORDER BY trigger_id")
test "$calendar_legacy_admissions" = $'00000000-0000-4000-8000-000000003033|9fcd449b-6096-5436-bb96-a601e9483d55\n00000000-0000-4000-8000-000000003035|86a701f6-d598-500a-93e7-f4d0dcd11887'
test "$(calendar_legacy_database -c "SELECT 'dbadmin_calendar_legacy.calendar_triggers'::regclass::oid")" = "$calendar_legacy_oid"
test "$(calendar_legacy_database -c "SELECT has_schema_privilege('calendar_v031_fixture_reader','dbadmin_calendar_legacy','USAGE')")" = f
test "$(calendar_legacy_database -c "SELECT source_kind,writable,actions_enabled,url_encrypted,password_encrypted FROM public.calendar_feeds")" = \
    'ical|f|f|fixture-url-ciphertext|fixture-password-ciphertext'
test "$(calendar_legacy_database -c "SELECT count(*) FROM public.calendar_triggers")" = 0
test "$(calendar_legacy_database -c "SELECT attnotnull FROM pg_attribute
    WHERE attrelid='public.calendar_triggers'::regclass AND attname='event_id'")" = t
test "$(calendar_legacy_database -c "SELECT checksum,status,attempts FROM public.dbadmin_actions WHERE key='$calendar_legacy_key'")" = \
    'calendar-0.3.1-read-only-feeds-and-dispatch-receipts-v2|applied|1'

calendar_legacy_second=$(calendar_legacy_dbadmin synchronize --mode test)
[[ "$calendar_legacy_second" == *'"verdict":"converged"'* && "$calendar_legacy_second" == *'"schema_changed":false'* &&
   "$calendar_legacy_second" != *'"app.calendar.archive_legacy_agendas"'* ]]
test "$(calendar_legacy_rows public work)" = "$calendar_legacy_tasks"
test "$(calendar_legacy_database -c "SELECT work_id FROM public.memory_usages
    WHERE id='00000000-0000-4000-8000-000000003038'")" = '9fcd449b-6096-5436-bb96-a601e9483d55'
calendar_legacy_database -c 'DELETE FROM public.calendar_feeds' >/dev/null
calendar_legacy_database -c "DELETE FROM public.work WHERE id IN
    ('00000000-0000-4000-8000-000000003032','9fcd449b-6096-5436-bb96-a601e9483d55')" >/dev/null
test "$(calendar_legacy_rows dbadmin_calendar_legacy calendar_feeds)" = "$calendar_legacy_feeds"
test "$(calendar_legacy_rows dbadmin_calendar_legacy calendar_triggers)" = "$calendar_legacy_receipts"
test "$(calendar_legacy_database -c "SELECT trigger_id, task_id FROM dbadmin_calendar_legacy.calendar_task_admissions ORDER BY trigger_id")" = "$calendar_legacy_admissions"

database -c 'DROP DATABASE rust_calendar_legacy' >/dev/null
database -c 'DROP ROLE calendar_v031_fixture_reader' >/dev/null
echo 'PostgreSQL Calendar 0.3.1 migration preserved original receipts and proved existing Task admissions without redispatch.'
