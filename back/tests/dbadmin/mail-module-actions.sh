# Run after the first Rust synchronization in the PostgreSQL test harness.

mail_snapshot_key=bridge.mail.backfill_outbound_agent_snapshots
mail_snapshot_checksum=agent-id-and-display-label-from-connection-v1
mail_snapshot_journal() {
    database -c "SELECT concat_ws('|',phase,checksum,status,attempts) FROM public.dbadmin_actions
        WHERE key='$mail_snapshot_key'"
}
test -z "$(mail_snapshot_journal)"
database -c 'ALTER TABLE public.mail_outbound_deliveries DROP COLUMN agent_id' >/dev/null
mail_snapshot_empty=$(dbadmin synchronize --mode test)
[[ "$mail_snapshot_empty" == *'"verdict":"converged"'* &&
   "$mail_snapshot_empty" == *"\"key\":\"$mail_snapshot_key\",\"phase\":\"after_expand\",\"status\":\"already_satisfied\""* ]]
test "$(mail_snapshot_journal)" = "after_expand|$mail_snapshot_checksum|already_satisfied|0"
test "$(database -c "SELECT required FROM public.dbadmin_action_revisions
    WHERE action_key='$mail_snapshot_key' AND checksum='$mail_snapshot_checksum'")" = t

database <<'SQL' >/dev/null
WITH fixture_user AS (
    -- Keep the identities expected by the later historical authentication fixture.
    INSERT INTO public.users (id,email,hashed_password,is_active)
    VALUES (910000001,'mail-action-owner@example.invalid','synthetic',true)
    RETURNING id
), fixture_title AS (
    INSERT INTO public.titles (label,gender) VALUES ('Mail action fixture','N')
    RETURNING id
), fixture_agents AS (
    INSERT INTO public.agents (user_id,title_id,first_name,last_name,code)
    SELECT fixture_user.id, fixture_title.id, info.first_name, info.last_name, info.code
    FROM fixture_user CROSS JOIN fixture_title CROSS JOIN (VALUES
        ('  Synthetic','Sender  ','mail-action-source'),
        ('Historical','Sender','mail-action-historical')
    ) AS info(first_name,last_name,code)
    RETURNING id,code
), fixture_service AS (
    INSERT INTO public.services (code,label,description,connection_schema)
    VALUES ('mail-action-service','Synthetic mail service','Mail migration fixture','{}')
    RETURNING id
)
INSERT INTO public.connections (service_id,agent_id,active)
SELECT fixture_service.id,fixture_agents.id,true
FROM fixture_service CROSS JOIN fixture_agents WHERE fixture_agents.code='mail-action-source';

ALTER TABLE public.mail_outbound_deliveries DROP COLUMN agent_id;
INSERT INTO public.mail_outbound_deliveries (
    id,connection_id,agent_label,idempotency_key,payload_fingerprint,rfc_message_id,
    ai_disclosure_version,status,accepted_recipients,rejected_recipients,updated_at
)
SELECT (format('10000000-0000-4000-8000-%s', lpad(info.number::text,12,'0')))::uuid,
       CASE WHEN info.connected THEN connection.id END, info.label, 'mail-action-' || info.name,
       repeat('3',64), format('<mail-action-%s@example.invalid>', info.name),
       'synthetic-v1','sent',1,0,'2026-01-01 01:00:00+00'
FROM (VALUES (1,'legacy','',true), (2,'historic-label','Earlier sender',true), (3,'detached','',false))
    AS info(number,name,label,connected)
CROSS JOIN public.connections AS connection
JOIN public.services AS service ON service.id=connection.service_id AND service.code='mail-action-service';
SQL

mail_snapshot_preview=$(dbadmin synchronize --mode test --dry-run)
[[ "$mail_snapshot_preview" == *'"schema_changed":true'* && "$mail_snapshot_preview" != *'"actions":'* ]]
test "$(database -c "SELECT count(*) FROM information_schema.columns WHERE
    table_schema='public' AND table_name='mail_outbound_deliveries' AND column_name='agent_id'")" = 0

mail_snapshot_run=$(dbadmin synchronize --mode test)
[[ "$mail_snapshot_run" == *'"verdict":"converged"'* &&
   "$mail_snapshot_run" == *"\"key\":\"$mail_snapshot_key\",\"phase\":\"after_expand\",\"status\":\"applied\""* ]]
test "$(mail_snapshot_journal)" = "after_expand|$mail_snapshot_checksum|applied|1"

mail_snapshot_rows() {
    database -c "SELECT delivery.idempotency_key, coalesce(agent.code,'-'), delivery.agent_label,
        delivery.updated_at = timestamptz '2026-01-01 01:00:00+00'
        FROM public.mail_outbound_deliveries AS delivery
        LEFT JOIN public.agents AS agent ON agent.id=delivery.agent_id
        WHERE delivery.idempotency_key LIKE 'mail-action-%' ORDER BY delivery.idempotency_key"
}
mail_snapshot_expected=$'mail-action-detached|-||t\nmail-action-historic-label|mail-action-source|Earlier sender|f\nmail-action-legacy|mail-action-source|Synthetic Sender|f'
test "$(mail_snapshot_rows)" = "$mail_snapshot_expected"

mail_snapshot_run=$(dbadmin synchronize --mode test)
# Other modules can report a satisfied postcondition without running a handler.
[[ "$mail_snapshot_run" == *'"verdict":"converged"'* && "$mail_snapshot_run" == *'"schema_changed":false'* &&
   "$mail_snapshot_run" != *'"status":"applied"'* &&
   "$mail_snapshot_run" != *"\"key\":\"$mail_snapshot_key\""* ]]
test "$(mail_snapshot_journal)" = "after_expand|$mail_snapshot_checksum|applied|1"
test "$(mail_snapshot_rows)" = "$mail_snapshot_expected"

database <<'SQL' >/dev/null
UPDATE public.mail_outbound_deliveries
SET agent_id=(SELECT id FROM public.agents WHERE code='mail-action-historical')
WHERE idempotency_key='mail-action-historic-label';
UPDATE public.mail_outbound_deliveries SET agent_id=NULL WHERE idempotency_key='mail-action-legacy';
UPDATE public.dbadmin_actions SET status='deferred', finished_at=NULL
WHERE key='bridge.mail.backfill_outbound_agent_snapshots';
SQL
mail_snapshot_historical_xmin=$(database -c "SELECT xmin FROM public.mail_outbound_deliveries
    WHERE idempotency_key='mail-action-historic-label'")
mail_snapshot_run=$(dbadmin synchronize --mode test)
[[ "$mail_snapshot_run" == *'"verdict":"converged"'* && "$mail_snapshot_run" == *'"schema_changed":false'* &&
   "$mail_snapshot_run" == *"\"key\":\"$mail_snapshot_key\",\"phase\":\"after_expand\",\"status\":\"applied\""* ]]
test "$(mail_snapshot_journal)" = "after_expand|$mail_snapshot_checksum|applied|2"
test "$(mail_snapshot_rows)" = "${mail_snapshot_expected/historic-label|mail-action-source/historic-label|mail-action-historical}"
test "$(database -c "SELECT xmin FROM public.mail_outbound_deliveries
    WHERE idempotency_key='mail-action-historic-label'")" = "$mail_snapshot_historical_xmin"

database <<'SQL' >/dev/null
DELETE FROM public.mail_outbound_deliveries WHERE idempotency_key LIKE 'mail-action-%';
-- Synchronization also provisions system connections for these fixture agents.
DELETE FROM public.connections WHERE agent_id IN (
    SELECT id FROM public.agents WHERE code IN ('mail-action-source','mail-action-historical')
);
DELETE FROM public.services WHERE code='mail-action-service';
DELETE FROM public.agents WHERE code IN ('mail-action-source','mail-action-historical');
DELETE FROM public.titles WHERE label='Mail action fixture';
DELETE FROM public.users WHERE email='mail-action-owner@example.invalid';
SQL
echo 'Mail module action backfilled connected legacy deliveries, preserved historical snapshots and resumed the stored checksum.'
