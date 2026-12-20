# Sourced only inside the disposable --events network, after the Rust tests.
event_db() {
    database -d rust_events "$@"
}
[[ "$scope" == --events && "$(event_db -c 'SELECT current_database()')" == rust_events ]]
source back/tests/events-maintenance.sh
if [[ "$events_files_only" == false && "$events_commands_only" == false ]]; then upgrade_events; fi
event_db -q <<'SQL'
INSERT INTO params(name,value) VALUES('DREAM_ENABLED','false'),('DREAM_POLL_SECONDS','1')
ON CONFLICT(name) DO UPDATE SET value=excluded.value;
SQL
# Bind the store only on the long-lived backend. A one-shot CLI would discard
# the marker along with its private tmpfs before the next synchronization.
event_site=''
if [[ "$events_commands_only" == true ]]; then event_site='APP_HOST: https://events.example.invalid'; fi
"${compose[@]}" -f - up --no-build --detach --wait --wait-timeout 60 backend <<YAML
services:
    backend:
        environment:
            $event_site
            GALARIS_FILE_ROOT: /run/galaris-file-fixtures
            POSTGRES_DB: rust_events
YAML
sync=$(dbadmin synchronize --mode test)
[[ "$sync" == *'"verdict":"converged"'*'"schema_changed":false'* ]]
people=$(event_db -q <<'SQL'
WITH people AS (
    INSERT INTO users(email,hashed_password,is_active)
    SELECT 'event-probe-'||n||'@example.invalid','synthetic',true FROM generate_series(1,102) n RETURNING id,email
), roleset AS (
    INSERT INTO roles(code) VALUES('probe-owner'),('probe-reader') RETURNING id,code
), privs AS (
    INSERT INTO role_privileges(role_id,privilege_id)
    SELECT r.id,p.id FROM roleset r,privileges p
    WHERE p.code IN ('PROJECT_ACCESS','FILE_ACCESS') OR
        (r.code='probe-owner' AND p.code IN ('DREAM_ACCESS','DREAM_EDIT','DREAM_CONFIG_ACCESS',
            'AGENT_MANAGE_ALL','PROJECT_EDIT','PROJECT_COMMENT','FILE_EDIT'))
), assignment AS (
    INSERT INTO assignments(user_id,role_id,is_default)
    SELECT p.id,r.id,true FROM people p,roleset r
    WHERE (p.email='event-probe-1@example.invalid')=(r.code='probe-owner')
), title AS (
    INSERT INTO titles(label,gender) VALUES('Synthetic','F') RETURNING id
), agent AS (
    INSERT INTO agents(user_id,title_id,code,first_name,last_name)
    SELECT p.id,t.id,'event-probe','Synthetic','Reader' FROM title t,people p
    WHERE p.email='event-probe-1@example.invalid' RETURNING id
), auth AS MATERIALIZED (
    SELECT id,email,'ut_'||gen_random_uuid() AS token FROM people
), credentials AS (
    INSERT INTO user_tokens(user_id,token_encrypted,token_hash,enabled)
    SELECT id,'synthetic',encode(sha256(convert_to(token,'UTF8')),'hex'),true FROM auth
)
SELECT json_build_object('agent',(SELECT id FROM agent),
    'users',json_agg(json_build_object('id',id,'token',token)
        ORDER BY (email='event-probe-1@example.invalid') DESC, id)) FROM auth;
SQL
)

probe() {
    printf '%s' "$people" | "${compose[@]}" run --rm -T --no-deps events-client "$@"
}
disk_files() {
    "${compose[@]}" exec -T backend sh -ec 'find "$GALARIS_FILE_ROOT" -mindepth 3 -type f -printf "%f\n"'
}
remote_files() {
    local service
    "${compose[@]}" up --build --detach --wait --wait-timeout 90 events-samba
    "${compose[@]}" exec -T --user writer events-samba sh -ec '
        cd /shares/synthetic
        mkdir Inbox Occupied Tree Tree/Nested Many Rejected Late
        printf "Late response" > Late/Child.txt
        n=0
        while [ "$n" -lt 501 ]; do
            n=$((n + 1))
            : > "Many/Item-$n.txt"
        done
        printf "Rollback" > Rejected/Child.txt
        printf "Synthetic file" > Inbox/Report.txt
        printf "Root" > Tree/Root.txt
        printf "Child" > Tree/Nested/Child.txt
    '
    service=$(event_db -q <<'SQL'
INSERT INTO role_privileges(role_id,privilege_id)
SELECT r.id,p.id FROM roles r,privileges p WHERE r.code='probe-owner' AND p.code IN ('CONNECTION_EDIT','FILE_INDEX_RUN');
INSERT INTO params(name,value) VALUES ('DREAM_MAX_ATTEMPTS','1') ON CONFLICT(name) DO UPDATE SET value=excluded.value;
ALTER TABLE file_index_runs ADD CONSTRAINT event_reject_page
    CHECK (root_uri <> 'event-storage://Rejected/' OR status <> 'success');
INSERT INTO services(code,label,description,connection_schema,file_share_config)
VALUES ('event-storage','Synthetic file server','',
    '{"params":{"login":{"type":"string"},"password":{"type":"password"},"services.fileindexing":{"type":"string"}}}',
    '{"service":"samba","base_url":"smb://events-samba/synthetic","param_map":{"login":"login","password":"password"}}')
RETURNING id;
SQL
)
    probe remote "$1" "$service"
    "${compose[@]}" exec -T --user writer events-samba sh -ec '
        cd /shares/synthetic
        test ! -e Inbox
        test -d Occupied
        test ! -e Archive/Report.txt
        test "$(cat Archive/Final.txt)" = "Synthetic file"
    '
    [[ "$(event_db -c "SELECT count(*) FROM file_catalog_entries f
        JOIN dream_event_occurrences e ON e.resource_key=f.id AND e.connection_id=f.connection_id
        WHERE f.present AND f.uri='event-storage://Archive/Final.txt'
          AND e.event_type IN ('file.observed','file.external_move_confirmed')
        GROUP BY f.id HAVING count(DISTINCT e.event_type)=2")" == 2 ]]
    echo "Samba renames preserved bytes and catalogue identity through Dream delivery."
    [[ "$(event_db -c "SELECT count(*) FROM file_catalog_entries f JOIN memory_urls u ON u.id=f.memory_url_id
        WHERE f.present AND f.uri IN ('event-storage://Tree/Root.txt','event-storage://Tree/Nested/Child.txt')
          AND u.url=f.uri AND u.memory_node_id IS NOT NULL")" == 2 ]]
    echo "Dream indexed nested Samba files and preserved the traversal limits."
    [[ "$(event_db -c "SELECT count(DISTINCT uri) FROM file_catalog_entries
        WHERE present AND uri LIKE 'event-storage://Many/Item-%'")" == 501 ]]
    [[ "$(event_db -c "SELECT array_agg(result_count ORDER BY created_at)
        FROM dream_receipts r JOIN file_index_runs f ON r.prepared_payload#>>'{discovery,run_id}'=f.id::text
        WHERE f.root_uri='event-storage://Many/' AND f.status='success' AND r.status='success'")" == '{500,1}' ]]
    [[ "$(event_db -c "SELECT count(*) FROM file_catalog_entries WHERE uri LIKE 'event-storage://Rejected/%'")" == 0 ]]
    echo "Dream resumed the second page and rolled back the rejected listing."
    local connection
    connection=$(event_db -c "SELECT id FROM connections WHERE service_id=$service")
    late_read "$1" "$connection" cancel cancelled '{file.index.cancelled,file.index.started}'
    late_read "$1" "$connection" replace excluded '{file.index.started}'
    local dav
    dav=$(event_db -q <<'SQL'
INSERT INTO services(code,label,description,connection_schema,file_share_config)
SELECT 'event-dav','Synthetic WebDAV','',connection_schema,
    '{"service":"nextcloud","base_url":"http://events-client:8080","param_map":{"login":"login","password":"password"}}'
FROM services WHERE code='event-storage' RETURNING id;
SQL
)
    printf '%s' "$people" | "${compose[@]}" run --rm -T --no-deps --use-aliases events-client webdav "$1" "$dav"
    [[ "$(event_db -c "SELECT count(*) FROM file_catalog_entries f JOIN memory_urls u ON u.id=f.memory_url_id
        WHERE f.present AND f.uri IN ('event-dav://Tree/Root.txt','event-dav://Tree/Nested/Child%20file.txt')
          AND u.url=f.uri AND u.memory_node_id IS NOT NULL")" == 2 ]]
    echo "Verified recursive Nextcloud traversal and incomplete WebDAV listing without deletion."
    event_db -q -c "INSERT INTO role_privileges(role_id,privilege_id)
        SELECT r.id,p.id FROM roles r,privileges p WHERE r.code='probe-owner'
          AND p.code IN ('DOCUMENT_ACCESS','SKILL_EDIT','MANAGE_ROLE','CALENDAR_EDIT','GOAL_EDIT','PROJECT_CONFIG_EDIT',
                         'TEAM_ACCESS','TEAM_EDIT','TEAM_MEMBERS_EDIT','MANAGE_ASSIGNMENT','AGENT_EDIT','SKILL_ASSIGN')"
    # Keep manual runs pending while checking the operator's repeated request.
    event_db -q -v people="$people" <<'SQL'
CREATE EXTENSION IF NOT EXISTS pgcrypto;
UPDATE users SET hashed_password=crypt('Synthetic-E23!',gen_salt('bf',4))
WHERE email='event-probe-1@example.invalid';
INSERT INTO params(name,value) VALUES ('goal.runtime.settings','{"goals_paused":true}')
ON CONFLICT(name) DO UPDATE SET value=excluded.value;
INSERT INTO services(code,label,description,connection_schema,can_disable)
VALUES ('chat','Chat','Synthetic native Chat','{}',false) ON CONFLICT(code) DO NOTHING;
WITH endpoint AS (
    INSERT INTO connections(service_id,agent_id,active)
    SELECT id,(:'people'::jsonb->>'agent')::integer,true FROM services WHERE code='chat'
    ON CONFLICT ON CONSTRAINT uq_connection_agent_service DO UPDATE SET active=true
    RETURNING id,service_id,agent_id
), humans AS (
    INSERT INTO messenger_users(id,service_id,external_id,display_name,galaris_user_id,is_ai)
    SELECT gen_random_uuid(),service_id,'user:'||u.id,u.email,u.id,false
    FROM endpoint,users u WHERE u.id IN ((:'people'::jsonb#>>'{users,0,id}')::integer,(:'people'::jsonb#>>'{users,1,id}')::integer)
    ON CONFLICT (service_id,galaris_user_id) DO UPDATE SET external_id=excluded.external_id
    RETURNING id,galaris_user_id
), bot AS (
    INSERT INTO messenger_users(id,service_id,external_id,display_name,agent_id,is_ai)
    SELECT gen_random_uuid(),service_id,'agent:'||agent_id,'Synthetic agent',agent_id,true FROM endpoint
    ON CONFLICT (service_id,external_id) DO UPDATE SET agent_id=excluded.agent_id RETURNING id
), rooms AS (
    INSERT INTO messenger_rooms(id,connection_id,external_id,label,kind,conversation_type,created_by,updated_by)
    SELECT gen_random_uuid(),e.id,'synthetic:'||h.id,'Synthetic chat','direct','text',h.galaris_user_id,h.galaris_user_id
    FROM humans h,endpoint e RETURNING id,created_by
)
INSERT INTO messenger_room_users(room_id,user_id,role,show_last_message)
SELECT r.id,member.id,member.role,true FROM rooms r JOIN humans h ON r.created_by=h.galaris_user_id CROSS JOIN bot b
CROSS JOIN LATERAL (VALUES (h.id,'owner'),(b.id,'member')) member(id,role);
SQL
    event_db -q -c "ALTER TABLE dream_event_deliveries ADD CONSTRAINT event_reject_domain CHECK (rule_key <> 'domains.reject')"
    local coverage
    coverage=$(awk -F '";"' '
        NR == FNR { if (FNR > 1 && catalogue[$3]++) exit 1; next }
        FNR > 1 {
            sub(/"$/, "", $8)
            if (NF != 8 || !($2 in catalogue) || seen[$2]++ || !$6) exit 1
            if ($3 == "raccordé") {
                if (!$4 || !$5 || !$7 || $8) exit 1
                print $2 "|" $4 "|" $5
            } else {
                if ($3 !~ /^(conditionnel|extension à développer|écarté)$/ || $4 || $5 || $7 || !$8) exit 1
                print $2 "||" $8
            }
        }
        END { if (length(catalogue) != length(seen)) exit 1 }
    ' _bmad-output/initiative-galaris/catalogue-evenements.csv _bmad-output/initiative-galaris/couverture-evenements.csv)
    local feed
    feed=$(event_db -q <<'SQL'
WITH provider AS (
    INSERT INTO services(code,label,description,connection_schema)
    VALUES('event-agenda','Synthetic calendar','','{}') RETURNING id
), account AS (
    INSERT INTO connections(agent_id,service_id,active)
    SELECT a.id,p.id,true FROM agents a,provider p WHERE a.code='event-probe' RETURNING id
)
INSERT INTO calendar_feeds(connection_id,label,source_kind,writable,initialized,sync_requested)
SELECT id,'Synthetic agenda','internal',true,true,false FROM account RETURNING id;
SQL
)
    probe cache "$1" setup
    event_db -q -c 'CREATE EXTENSION IF NOT EXISTS pg_stat_statements; SELECT pg_stat_statements_reset()' >/dev/null
    probe cache "$1"
    local fetches
    fetches=$(event_db -c "SELECT coalesce(sum(calls),0) FROM pg_stat_statements
        WHERE query LIKE '%SELECT id, rules FROM dream_event_rulesets%'")
    # Allow an independent background renewal on either instance.
    echo "Ten catalogue reads with a live rule, $fetches rule fetches including renewals."
    (( fetches <= 2 ))
    probe domains "$1" "$connection" "$coverage" "$feed"
    [[ "$(event_db -c "SELECT count(*) FROM dream_event_occurrences e JOIN dream_event_deliveries d ON d.occurrence_id=e.id
        WHERE d.rule_key LIKE 'domains.%' AND (e.recipient_id IS NOT NULL OR e.agent_id IS NOT NULL OR e.resource_key IS NOT NULL
              OR e.resource_hash IS NOT NULL OR e.connection_id IS NOT NULL)")" == 0 ]]
}
late_read() {
    local server=$1 connection=$2 action=$3 terminal=$4 expected=$5 result tick
    "${compose[@]}" pause events-samba
    # Wait for the real SMB process before cancelling or replacing the binding.
    if ! probe remote-read "$server" begin ||
        ! "${compose[@]}" exec -T "$server" sh -ec '
            for attempt in 1 2 3 4 5; do
                if grep -qx smbclient /proc/[0-9]*/comm; then exit 0; fi
                sleep 1
            done
            exit 1' ||
        ! probe remote-read "$server" "$action" "$connection"; then
        "${compose[@]}" unpause events-samba
        return 1
    fi
    "${compose[@]}" unpause events-samba
    for (( tick=0; tick<45; tick++ )); do
        result=$(event_db -c "SELECT array_agg(e.event_type ORDER BY e.event_type)
            FROM file_index_runs f JOIN dream_receipts r ON r.prepared_payload#>>'{discovery,run_id}'=f.id::text
            JOIN dream_event_occurrences e ON e.resource_key=f.id
            JOIN dream_event_deliveries d ON d.occurrence_id=e.id
            WHERE f.root_uri='event-storage://Late/' AND f.status='$terminal' AND f.scanned=0
              AND r.status='success' AND r.result_count=0
            HAVING bool_and(CASE WHEN '$terminal'='excluded'
                THEN d.status='skipped' AND d.reason='access_lost' ELSE d.status='success' END)")
        [[ "$result" == "$expected" ]] && break
        sleep 1
    done
    [[ "$result" == "$expected" ]]
    [[ "$(event_db -c "SELECT count(*) FROM file_catalog_entries WHERE uri LIKE 'event-storage://Late/%'")" == 0 ]]
    echo "Late Samba response discarded after $action."
}
event_admin() {
    local tick state
    event_db -q <<'SQL'
CREATE EXTENSION IF NOT EXISTS pgcrypto;
UPDATE users SET hashed_password=crypt('Synthetic-E23!',gen_salt('bf',4)),language='en'
WHERE email='event-probe-1@example.invalid';
UPDATE params SET value='false' WHERE name='DREAM_ENABLED';
INSERT INTO params(name,value) VALUES ('DREAM_MAX_ATTEMPTS','1') ON CONFLICT(name) DO UPDATE SET value=excluded.value;
SQL
    probe admin
    event_db -q <<'SQL'
UPDATE dream_event_deliveries SET status='error',attempts=1,reason='action_failed'
WHERE rule_key='admin.sibling' AND status='pending';
UPDATE dream_event_deliveries SET status='running',attempts=1,lease_token=gen_random_uuid(),
    lease_expires_at=statement_timestamp()-interval '1 minute'
WHERE rule_key='admin.failed' AND status='pending';
SQL
    for (( tick=0; tick<30; tick++ )); do
        state=$(event_db -c "SELECT status||':'||reason FROM dream_event_deliveries WHERE rule_key='admin.failed'")
        [[ "$state" == 'error:lease_expired' ]] && break
        sleep 1
    done
    [[ "$state" == 'error:lease_expired' ]]
    echo "Recovered the expired lease while Dream was paused."
    if [[ "$events_admin_only" == true ]]; then
        # 20 recent completions with known delays, one outside the window
        # and eleven slower branches. A priority percentile cannot be obtained
        # by averaging the individual rule percentiles.
        event_db -q <<'SQL'
WITH sample AS (
    INSERT INTO dream_event_occurrences(id,event_type,source,ruleset_id,created_at)
    SELECT gen_random_uuid(),'share.granted','project',(SELECT max(id) FROM dream_event_rulesets),
        statement_timestamp()-n*interval '1 second' FROM generate_series(1,32) n RETURNING id
), orders AS (
    SELECT id,row_number() OVER (ORDER BY id) AS n FROM sample
), delays AS (
    SELECT *,statement_timestamp()-CASE WHEN n=21 THEN interval '25 hours' ELSE interval '1 minute' END AS ended
    FROM orders
)
INSERT INTO dream_event_deliveries(id,occurrence_id,rule_key,action,priority,status,reason,
    attempts,lease_expirations,created_at,updated_at)
SELECT gen_random_uuid(),id,CASE WHEN n<=21 THEN 'sample.window' ELSE 'sample.other.'||n END,
    'refresh_dream',1,CASE WHEN n BETWEEN 18 AND 20 THEN 'skipped' ELSE 'success' END,
    CASE WHEN n IN (2,3) THEN 'coalesced' END,CASE WHEN n=1 THEN 3 ELSE 1 END,CASE WHEN n=1 THEN 2 ELSE 0 END,
    ended-CASE WHEN n<=20 THEN n*interval '100 milliseconds' ELSE interval '10 seconds' END,ended
FROM delays;
WITH source AS (
    INSERT INTO dream_receipts(id,mechanism_key,subject_kind,subject_id,status,attempts)
    VALUES(gen_random_uuid(),'memory.document_structure','document','document:synthetic-source','success',1)
    RETURNING id
)
UPDATE dream_event_occurrences e
SET event_type='dream.run.started',source='dream',dream_receipt_id=source.id
FROM source,dream_event_deliveries d WHERE d.occurrence_id=e.id AND d.rule_key='sample.other.32';
SQL
        probe diagnostics sample
    fi
    "${compose[@]}" up --no-deps --no-build --pull never --detach --wait --wait-timeout 60 events-ui
    printf '%s' "$people" | "${compose[@]}" run --rm -T --no-deps events-browser "{\"admin\":true,\"sample\":$events_admin_only}"
    "${compose[@]}" stop events-ui
}
if [[ "$events_commands_only" == true ]]; then
    work=$(event_db -q <<'SQL'
INSERT INTO role_privileges(role_id,privilege_id)
SELECT r.id,p.id FROM roles r,privileges p WHERE r.code='probe-owner'
    AND p.code IN ('WORK_EDIT','PROJECT_CONFIG_EDIT','TOPIC_EDIT','TOPIC_ACCESS','CALENDAR_EDIT',
        'CREATE_USER','UPDATE_USER','DELETE_USER','READ_USER','PROCESS_ADMIN',
        'MEMORY_EDIT','DISPATCHER_EVALUATION_EDIT','AGENT_EDIT','DOCUMENT_ACCESS','DOCUMENT_EDIT','MESSAGING_CONFIG_EDIT',
        'SKILL_EDIT','SKILL_ASSIGN','CONNECTION_EDIT','SERVICE_EDIT','CHAT_ACCESS','CHAT_MANAGE','CHAT_SEND');
-- Alternate legacy representations of the same effective runtime values.
INSERT INTO params(name,value) VALUES ('DREAM_ENABLED','off'), ('WEB_PUSH_DELAY_SECONDS','3')
ON CONFLICT(name) DO UPDATE SET value=excluded.value;
ALTER TABLE dream_event_deliveries ADD CONSTRAINT event_reject_command CHECK (rule_key <> 'commands.reject');
INSERT INTO services(code,label,description,connection_schema,can_disable)
VALUES ('chat','Chat','Synthetic native Chat','{}',false) ON CONFLICT(code) DO NOTHING;
INSERT INTO connections(service_id,agent_id,active)
SELECT s.id,a.id,true FROM services s,agents a WHERE s.code='chat' AND a.code='event-probe'
ON CONFLICT ON CONSTRAINT uq_connection_agent_service DO UPDATE SET active=true;
CREATE EXTENSION IF NOT EXISTS pgcrypto;
UPDATE users SET hashed_password=crypt('Synthetic-E23!',gen_salt('bf',4)),language='en'
WHERE email='event-probe-1@example.invalid';
INSERT INTO params(name,value) VALUES ('PLATFORM_SMTP_HOST','events-client'),
    ('PLATFORM_SMTP_PORT','2525'),('PLATFORM_SMTP_SECURITY','none'),
    ('PLATFORM_SMTP_AUTHENTICATION','none'),('PLATFORM_SMTP_FROM','sender@example.invalid')
ON CONFLICT(name) DO UPDATE SET value=excluded.value;
INSERT INTO work(id,label,agent_id,requester_user_id,ai,cost,objective,status)
SELECT gen_random_uuid(),'Synthetic completed work',id,user_id,false,0,'Synthetic link','SUCCESS'
FROM agents WHERE code='event-probe' RETURNING id;
SQL
)
    calendar=$(event_db -q <<'SQL'
WITH provider AS (
    INSERT INTO services(code,label,description,connection_schema)
    VALUES('event-calendar','Synthetic calendar','','{}') RETURNING id
), account AS (
    INSERT INTO connections(agent_id,service_id,active)
    SELECT a.id,p.id,true FROM agents a,provider p WHERE a.code='event-probe' RETURNING id
)
INSERT INTO calendar_feeds(connection_id,label,source_kind,writable,initialized,sync_requested,is_default)
SELECT id,'Synthetic agenda','internal',true,true,false,false FROM account RETURNING id;
SQL
)
    engine=$(event_db -q -c "INSERT INTO services(code,label,description,connection_schema)
        VALUES('fake','Synthetic process engine','','{\"params\":{\"login\":{\"type\":\"string\"},\"password\":{\"type\":\"password\"}}}')
        ON CONFLICT(code) DO UPDATE SET connection_schema=excluded.connection_schema RETURNING id")
    printf '%s' "$people" | "${compose[@]}" run --rm -T --no-deps --use-aliases events-client commands "$work" "$calendar" "$engine"
    exit 0
fi
if [[ "$events_admin_only" == true ]]; then
    event_admin
    maintenance
    exit 0
fi
if [[ "$events_files_only" == true ]]; then
    probe expired setup
    # Expire the first attempt. A malformed projection then fails on the
    # second and third attempts, with one scheduled retry in between.
    event_db -q <<'SQL'
INSERT INTO params(name,value) VALUES ('DREAM_MAX_ATTEMPTS','3')
ON CONFLICT(name) DO UPDATE SET value=excluded.value;
INSERT INTO dream_receipts(id,mechanism_key,subject_kind,subject_id,attempts,lease_token,lease_owner,lease_expires_at)
VALUES (gen_random_uuid(),'memory.document_structure','document','document:invalid',1,gen_random_uuid(),
        'synthetic',now()-interval '1 minute');
UPDATE params SET value='true' WHERE name='DREAM_ENABLED';
SQL
    probe expired retry
    [[ "$(event_db -q -c "UPDATE dream_receipts SET available_at=now() WHERE subject_id='document:invalid'
        AND status='retry' AND lease_token IS NULL RETURNING attempts")" == 2 ]]
    probe expired terminal
    [[ "$(event_db -q -c "SELECT attempts FROM dream_receipts WHERE subject_id='document:invalid'
        AND status='error' AND lease_token IS NULL")" == 3 ]]
    remote_files backend
    exit 0
fi
event_db -q <<'SQL'
ALTER TABLE dream_event_deliveries ADD CONSTRAINT event_probe_failure CHECK(rule_key <> 'probe.failure');
-- The delivery's own UUID is never an occurrence key. This additional test-only
-- constraint fails at COMMIT, after the staged bytes have been linked.
ALTER TABLE dream_event_deliveries ADD CONSTRAINT event_probe_late
    FOREIGN KEY(id) REFERENCES dream_event_occurrences(id) DEFERRABLE INITIALLY DEFERRED;
SQL
probe late
[[ "$(event_db -c "SELECT count(*) FROM files WHERE name IN ('late.pdf','first.pdf','second.pdf')")" == 0 ]]
remaining=$(disk_files)
[[ -z "$remaining" ]]
echo "Rejected commits left no agent or task files in the store."
event_db -q -c 'ALTER TABLE dream_event_deliveries DROP CONSTRAINT event_probe_late'
probe rollback
[[ "$(event_db -c 'SELECT count(*) FROM dream_event_occurrences')" == 0 ]]
[[ "$(event_db -c "SELECT count(*) FROM files WHERE name='rejected.pdf'")" == 0 ]]
[[ "$(event_db -c "SELECT count(*) FROM files WHERE name IN ('revised.pdf','renamed.pdf') AND deleted_at IS NOT NULL")" == 2 ]]
remaining=$(disk_files)
[[ "$remaining" == "$(event_db -c "SELECT id FROM files WHERE name='revised.pdf' AND purged_at IS NULL")" ]]
event_db -q -c 'ALTER TABLE dream_event_deliveries DROP CONSTRAINT event_probe_failure'
publisher=$(event_db -c 'SELECT id FROM dream_event_instances')
[[ "$publisher" =~ ^[0-9a-f-]{36}$ ]]
"${compose[@]}" up --no-deps --no-build --pull never --detach --wait --wait-timeout 60 events-peer
probe pause
before_sync=$(event_db -c 'SELECT count(*) FROM dream_event_occurrences')
[[ "$before_sync" == 2 ]]
sync=$(dbadmin synchronize --mode test)
[[ "$sync" == *'"verdict":"converged"'*'"schema_changed":false'* ]]
[[ "$(event_db -c 'SELECT count(*) FROM dream_event_occurrences')" == "$before_sync" ]]
[[ "$(event_db -c "SELECT count(*) FROM dream_event_deliveries WHERE status='pending' AND attempts=0")" == 4 ]]
event_db -q -c "UPDATE params SET value='true' WHERE name='DREAM_ENABLED'"
probe resume
event_db -q -c "UPDATE params SET value='false' WHERE name='DREAM_ENABLED'"

report="artifacts/events/$project.jsonl"
mkdir -p artifacts/events
image=$(docker inspect --format '{{.Image}}' "$("${compose[@]}" ps -q backend)")
printf '{"head":"%s","image":"%s"}\n' "$(git rev-parse HEAD)" "$image" > "$report"
probe propagation | tee -a "$report"
"${compose[@]}" pause events-peer
if ! probe lag suspend; then
    "${compose[@]}" unpause events-peer
    exit 1
fi
"${compose[@]}" unpause events-peer
probe lag confirm
# Reject only peer renewals, while both HTTP servers can still reach the database.
event_db -q -c "ALTER TABLE dream_event_instances ADD CONSTRAINT event_probe_lease
    CHECK (id='$publisher') NOT VALID"
probe lease fail
for (( tick=0; tick<35; tick++ )); do
    [[ "$(event_db -c "SELECT count(*) FROM dream_event_instances
        WHERE id<>'$publisher' AND expires_at>clock_timestamp()")" == 0 ]] && break
    sleep 1
done
probe lease expired
event_db -q -c 'ALTER TABLE dream_event_instances DROP CONSTRAINT event_probe_lease'
probe lease rejoin
"${compose[@]}" stop events-peer

# A competing scheduler must not create a second idle transition.
probe slots setup
event_db -q -c "UPDATE params SET value='true' WHERE name='DREAM_ENABLED'"
probe slots opened
event_db -q <<'SQL' >/dev/null
BEGIN;
SELECT pg_advisory_xact_lock(hashtextextended('galaris:dream:scheduler',0));
SELECT pg_sleep(5);
COMMIT;
SQL
sleep 3
probe slots opened
event_db -q <<'SQL'
WITH service AS (
    INSERT INTO services(code,label,description,connection_schema)
    VALUES('slot-probe','Synthetic slot','','{}') RETURNING id
), account AS (
    INSERT INTO connections(service_id,agent_id,active)
    SELECT s.id,a.id,false FROM service s,agents a WHERE a.code='event-probe' RETURNING id
), room AS (
    INSERT INTO messenger_rooms(id,connection_id,external_id,label,kind,conversation_type)
    SELECT gen_random_uuid(),id,'slot-probe','Synthetic call','direct','audio' FROM account RETURNING id
)
INSERT INTO voice_sessions(id,messenger_room_id,started_at) SELECT gen_random_uuid(),id,now() FROM room;
INSERT INTO work(id,label,agent_id,requester_user_id,ai,cost,objective,status,lease_token,lease_owner,lease_expires_at)
SELECT gen_random_uuid(),'Synthetic slot work',id,user_id,false,0,'Synthetic slot','EXEC',
    gen_random_uuid(),'slot-probe',now()+interval '10 minutes' FROM agents WHERE code='event-probe';
SQL
probe slots blocked
event_db -q <<'SQL'
BEGIN;
UPDATE voice_sessions SET status='CANCELLED',finished_at=clock_timestamp()
WHERE messenger_room_id IN (SELECT id FROM messenger_rooms WHERE external_id='slot-probe');
UPDATE work SET status='SUCCESS',lease_token=NULL,lease_owner=NULL,lease_expires_at=NULL
WHERE lease_owner='slot-probe';
COMMIT;
SQL
probe slots released
event_db -q -c "ALTER TABLE dream_event_deliveries ADD CONSTRAINT event_probe_due
    CHECK (rule_key<>'slot.queue' OR status<>'success') NOT VALID"
probe slots failure
event_db -q <<'SQL'
ALTER TABLE dream_event_deliveries DROP CONSTRAINT event_probe_due;
UPDATE dream_event_deliveries SET available_at=clock_timestamp()+interval '5 seconds'
WHERE rule_key='slot.queue' AND status='retry';
SQL
probe slots recovered
[[ "$(event_db -c "SELECT count(*) FROM dream_event_deliveries WHERE rule_key='slot.queue'
    AND attempts=2 AND updated_at>=available_at AND updated_at<available_at+interval '2 seconds'")" == 1 ]]
event_db -q -c "UPDATE params SET value='false' WHERE name='DREAM_ENABLED'"

# Enable statement timing only after fixture setup. Omit bound values.
event_db -q <<'SQL'
CREATE EXTENSION pg_stat_statements;
ALTER SYSTEM SET log_parameter_max_length=0;
ALTER SYSTEM SET log_statement='all';
SELECT pg_reload_conf();
SQL
for size in 1 100; do
    for mode in baseline observe immediate access deferred backlog draining; do
        if [[ "$mode" == draining ]]; then
            event_db -q -c "UPDATE params SET value='true' WHERE name='DREAM_ENABLED'"
        fi
        event_db -q -c "SELECT 'event_probe_${mode}_${size}',pg_stat_statements_reset()" >/dev/null
        probe measure "$mode" "$size" | tee -a "$report"
        admissions=$(event_db -c "SELECT coalesce(sum(calls),0) FROM pg_stat_statements
            WHERE query LIKE 'WITH input AS MATERIALIZED%dream_event_occurrences%'")
        if [[ "$mode" == deferred || "$mode" == backlog || "$mode" == draining ]]; then
            [[ "$admissions" == 20 ]]
        else
            [[ "$admissions" == 0 ]]
        fi
    done
    event_db -q -c "UPDATE params SET value='false' WHERE name='DREAM_ENABLED'"
    [[ "$(event_db -c "SELECT count(*) FROM dream_event_deliveries
        WHERE rule_key LIKE '%.queue.$size' AND status='success' AND attempts=1")" -gt 0 ]]
    unexpected=$(event_db -c "SELECT status,reason,count(*) FROM dream_event_deliveries
        WHERE rule_key LIKE '%.queue.$size' AND status NOT IN ('pending','running','success')
        GROUP BY status,reason")
    if [[ -n "$unexpected" ]]; then
        printf 'Unexpected recovery states for %s recipients: %s\n' "$size" "$unexpected" >&2
        exit 1
    fi
    # Time the leased operations, not the individual receipts covered by
    # each notification. Account for every admission, including pending work.
    metrics=$(event_db -c "WITH cohort AS (
        SELECT status,attempts,updated_at,reason FROM dream_event_deliveries
        WHERE rule_key LIKE '%.queue.$size'
    ), signals AS (
        SELECT updated_at - lag(updated_at) OVER (ORDER BY updated_at) AS elapsed
        FROM cohort WHERE status='success' AND reason IS NULL
    ) SELECT json_build_object('recipients',$size,
        'min_completion_gap_ms',(SELECT floor(extract(epoch FROM min(elapsed))*1000) FROM signals),
        'refreshes',(SELECT count(*) FROM signals),
        'coalesced',count(*) FILTER (WHERE status='success' AND reason='coalesced'),
        'remaining',count(*) FILTER (WHERE status IN ('pending','running')))
    FROM cohort
    HAVING count(*)=60*$size AND bool_and(CASE status
        WHEN 'pending' THEN attempts=0
        WHEN 'running' THEN attempts=1
        WHEN 'success' THEN attempts=1 AND (reason IS NULL OR reason='coalesced')
        ELSE false END)
        AND (SELECT min(elapsed) FROM signals)>=interval '1 second'")
    [[ -n "$metrics" ]]
    printf '%s\n' "$metrics" | tee -a "$report"
done
"${compose[@]}" logs --no-color --no-log-prefix postgres |
    grep -E '(statement|execute [^:]+): ' |
    "${compose[@]}" run --rm -T --no-deps events-client transactions | tee -a "$report"
probe subscriptions
probe lifecycle
[[ "$(event_db -c "SELECT count(*) FROM dream_event_deliveries d JOIN dream_event_occurrences e
    ON d.occurrence_id=e.id JOIN files f ON f.id=e.resource_key
    WHERE e.event_type='file.deleted' AND e.source='project' AND f.deleted_at IS NOT NULL
      AND d.rule_key='delete.queued' AND d.attempts=0 AND d.status='pending'")" == 1 ]]

# Delay the first command at the ruleset FK, without installing a trigger.
order_fixture=$(probe order setup)
read -r slow fast launched <<< "$order_fixture"
[[ "$slow" =~ ^[0-9a-f-]{36}$ && "$fast" =~ ^[0-9a-f-]{36}$ && "$launched" =~ ^[0-9]+$ ]]
coproc RULE_LOCK { event_db -q; }
lock_pid=$RULE_LOCK_PID
printf '%s\n' "BEGIN; SET LOCAL idle_in_transaction_session_timeout='25s';
    SELECT pg_backend_pid() FROM dream_event_rulesets ORDER BY id DESC LIMIT 1 FOR UPDATE;" >&"${RULE_LOCK[1]}"
read -r -t 10 blocker <&"${RULE_LOCK[0]}"
[[ "$blocker" =~ ^[0-9]+$ ]]
probe order slow "$slow" &
first_request=$!
for attempt in {1..50}; do
    blocked=$(event_db -c "SELECT EXISTS(SELECT FROM pg_stat_activity WHERE $blocker=ANY(pg_blocking_pids(pid)))")
    [[ "$blocked" == t ]] && break
    sleep 0.05
done
[[ "$blocked" == t ]]
probe order fast "$fast" "$launched"
printf 'COMMIT;\n\\q\n' >&"${RULE_LOCK[1]}"
wait "$lock_pid"
wait "$first_request"
probe order confirmed "$slow" "$launched"

# A rejected grouped receipt must leave the leased action independent.
probe refresh setup
event_db -q <<'SQL'
ALTER TABLE dream_event_deliveries ADD CONSTRAINT event_probe_group
    CHECK ((rule_key <> 'group.single' OR reason IS DISTINCT FROM 'coalesced')
       AND (rule_key <> 'group.rejected' OR status <> 'success' OR reason IS NOT DISTINCT FROM 'coalesced'));
INSERT INTO params(name,value) VALUES ('DREAM_ENABLED','true'), ('DREAM_MAX_ATTEMPTS','1')
ON CONFLICT(name) DO UPDATE SET value=excluded.value;
SQL
probe refresh check
event_db -q <<'SQL'
UPDATE params SET value='false' WHERE name='DREAM_ENABLED';
ALTER TABLE dream_event_deliveries DROP CONSTRAINT event_probe_group;
SQL

# Drain a finite backlog with all three priorities on the same project.
probe diagnostics before | tee -a "$report"
probe priorities
probe diagnostics backlog | tee -a "$report"
started=$(event_db -c "UPDATE params SET value='true' WHERE name='DREAM_ENABLED' RETURNING clock_timestamp()" -q)
for (( tick=0; tick<60; tick++ )); do
    [[ "$(event_db -c "SELECT count(*) FROM dream_event_deliveries
        WHERE rule_key='drain.low' AND status='success'")" == 1 ]] && break
    sleep 1
done
event_db -q -c "UPDATE params SET value='false' WHERE name='DREAM_ENABLED'"
drain=$(event_db -c "WITH levels AS (
    SELECT priority,count(*) AS receipts,count(*) FILTER (WHERE reason IS NULL) AS signals,
        min(updated_at) AS first_done,max(updated_at) AS last_done,min(created_at) AS oldest,
        bool_and(status='success' AND attempts=1 AND (reason IS NULL OR reason='coalesced')) AS ok
    FROM dream_event_deliveries WHERE rule_key LIKE 'drain.%' GROUP BY priority
) SELECT json_build_object('drain',json_agg(json_build_object(
    'priority',priority,'receipts',receipts,'refreshes',signals,
    'elapsed_ms',round(extract(epoch FROM last_done-'$started'::timestamptz)*1000),
    'oldest_ms',round(extract(epoch FROM last_done-oldest)*1000)) ORDER BY priority))
FROM (SELECT *,lag(last_done) OVER (ORDER BY priority) AS previous FROM levels) ordered
HAVING array_agg(receipts ORDER BY priority)=ARRAY[2999,3000,1]::bigint[]
    AND array_agg(signals ORDER BY priority)=ARRAY[6,6,1]::bigint[]
    AND bool_and(ok AND (previous IS NULL OR first_done>previous))")
[[ -n "$drain" ]]
printf '%s\n' "$drain" | tee -a "$report"
probe diagnostics drained | tee -a "$report"

# Browser convergence across tabs, disconnections and two real server instances.
event_db -q -c 'ALTER SYSTEM RESET log_statement'
event_db -q -c 'SELECT pg_reload_conf()' >/dev/null
reader=$(event_db -q <<'SQL'
CREATE EXTENSION IF NOT EXISTS pgcrypto;
WITH person AS (
    UPDATE users SET hashed_password=crypt('Synthetic-E23!',gen_salt('bf',4))
    WHERE email IN ('event-probe-2@example.invalid','event-probe-3@example.invalid') RETURNING id,email
), agent AS (
    INSERT INTO agents(user_id,title_id,code,first_name,last_name)
    SELECT p.id,a.title_id,'event-reader','Synthetic','Reader' FROM person p,agents a
    WHERE p.email='event-probe-3@example.invalid' AND a.code='event-probe' RETURNING id
)
SELECT json_build_object('id',p.id,'email',p.email,'agent',(SELECT id FROM agent),
    'other',(SELECT email FROM person WHERE id<>p.id)) FROM person p WHERE p.email='event-probe-3@example.invalid';
SQL
)
"${compose[@]}" up --no-deps --no-build --pull never --detach --wait --wait-timeout 60 events-ui events-peer
printf '%s' "$people" | "${compose[@]}" run --rm -T --no-deps events-browser "$reader" | tee -a "$report"
previous_publisher=$(event_db -c 'SELECT publisher FROM dream_monitoring WHERE id=1')
[[ -n "$previous_publisher" ]]
"${compose[@]}" stop events-ui events-peer
for (( tick=0; tick<15; tick++ )); do
    recovered=$(event_db -c "SELECT publisher<>'$previous_publisher'::uuid
        AND runtime->>'worker_running'='true' AND published_at>clock_timestamp()-interval '5 seconds'
        FROM dream_monitoring WHERE id=1")
    [[ "$recovered" == t ]] && break
    sleep 1
done
[[ "$recovered" == t ]]
echo "Verified Dream monitoring takeover on the surviving server."

# Roll back summary publication after the derivative write. A reader initially
# has the same rights on two PDFs. Revoke one before retry.
event_db -q <<'SQL'
INSERT INTO params(name,value) VALUES ('DREAM_ENABLED','false'), ('DREAM_MAX_ATTEMPTS','2')
ON CONFLICT(name) DO UPDATE SET value=excluded.value;
ALTER TABLE dream_event_deliveries ADD CONSTRAINT event_pdf_fault
    CHECK (action<>'summarize_pdf' OR status<>'success') NOT VALID;
SQL
pdf_fixture=$(probe pdf setup)
# Hold only the new publication deliveries. Suspending their rule would
# prevent admission altogether and fail to exercise late revalidation.
event_db -q <<'SQL'
ALTER TABLE dream_event_deliveries ALTER COLUMN available_at SET DEFAULT now() + interval '10 minutes';
UPDATE params SET value='true' WHERE name='DREAM_ENABLED';
SQL
probe pdf failure "$pdf_fixture"
event_db -q -v fixture="$pdf_fixture" <<'SQL'
ALTER TABLE dream_event_deliveries DROP CONSTRAINT event_pdf_fault;
ALTER TABLE dream_event_deliveries ALTER COLUMN available_at SET DEFAULT now();
-- The reader still has access to this file but the original derivative
-- has been superseded. The other file has just lost its reader.
UPDATE file_derivatives SET fingerprint=repeat('0',64)
WHERE file_id=(:'fixture'::jsonb#>>'{fixtures,0,file}')::uuid
  AND id IN (SELECT resource_key FROM dream_event_occurrences WHERE event_type='file.index.derivative_ready');
UPDATE dream_event_deliveries SET available_at=clock_timestamp()
WHERE (rule_key='pdf.content' AND status='retry') OR (rule_key='derivative.ready' AND status='pending');
SQL
probe pdf resume
probe pdf recovered "$pdf_fixture"
# Create the administrator's attachment before stopping the producer. Its
# private tmpfs and store marker disappear when the container stops.
event_admin

# Persist two siblings on the producer, then run only the other server. Force
# the status update after NOTIFY to fail. The signal must roll back with it.
probe recovery setup
"${compose[@]}" stop backend
event_db -q <<'SQL'
ALTER TABLE dream_event_deliveries ADD CONSTRAINT event_probe_apply
    CHECK (rule_key <> 'recovery.signal' OR status <> 'success');
INSERT INTO params(name,value) VALUES ('DREAM_ENABLED','true'), ('DREAM_MAX_ATTEMPTS','1')
    ON CONFLICT(name) DO UPDATE SET value=excluded.value;
SQL
"${compose[@]}" up --no-deps --no-build --pull never --detach --wait --wait-timeout 60 events-peer
probe recovery resume
event_db -q -c 'ALTER TABLE dream_event_deliveries DROP CONSTRAINT event_probe_apply'
probe recovery retry
probe pdf restart "$pdf_fixture"
remote_files events-peer
"${compose[@]}" stop events-peer
maintenance
printf 'Event pilot results in %s\n' "$report"
