-- A single immutable file with independent readers. No user or agent may
-- retain visibility because they used to have a grant through a different path.
BEGIN;
INSERT INTO users(email,hashed_password,is_active)
VALUES(gen_random_uuid()||'@example.invalid','synthetic',true)
RETURNING id AS person \gset
INSERT INTO titles(label,gender)
VALUES('Reader','X')
RETURNING id AS title \gset
INSERT INTO agents(user_id,title_id,code,first_name,last_name)
VALUES(:person,:title,'reader-'||gen_random_uuid(),'Synthetic','Reader')
RETURNING id AS bot \gset
INSERT INTO files(id,name,original_name,media_type,size_bytes,sha256,backend,storage_key)
VALUES(gen_random_uuid(),'a','a','text/plain',1,repeat('a',64),'disk',gen_random_uuid()::text)
RETURNING id AS file \gset
INSERT INTO share_configs(id,resource_kind)
VALUES(gen_random_uuid(),'project')
RETURNING id AS policy \gset
INSERT INTO projects(label,owner_user_id,share_id)
VALUES('Synthetic',:person,:'policy')
RETURNING id AS project \gset
INSERT INTO share_configs(id,resource_kind)
VALUES(gen_random_uuid(),'project_task')
RETURNING id AS taskshare \gset
INSERT INTO project_tasks(title,owner_user_id,share_id,project_id,tracker_id,status_id)
SELECT 'Sample',:person,:'taskshare',:project,
    (SELECT id FROM project_trackers LIMIT 1),(SELECT id FROM project_task_status LIMIT 1)
RETURNING id AS task \gset
INSERT INTO file_aliases(id,file_id,uri)
VALUES(gen_random_uuid(),:'file','file://'||:'file');
INSERT INTO project_task_attachments(id,task_id,resource_uri)
VALUES(:'file',:task,'file://'||:'file');

CREATE FUNCTION pg_temp.check_file_readers(target uuid, humans integer[], bots integer[], stage text)
RETURNS void LANGUAGE plpgsql AS $$
DECLARE
    grants jsonb;
BEGIN
    IF ARRAY(SELECT user_id FROM file_user_access WHERE file_id=target ORDER BY user_id)
        <> ARRAY(SELECT unnest(humans) ORDER BY 1)
    OR ARRAY(SELECT agent_id FROM file_agent_access WHERE file_id=target ORDER BY agent_id)
        <> ARRAY(SELECT unnest(bots) ORDER BY 1) THEN
        RAISE EXCEPTION 'Unexpected file readers at %',stage;
    END IF;
    -- Check the projection used by the Project event producer even when the
    -- last reader has left. Rebuilding rights alone never publishes a fact.
    SELECT item->2 INTO STRICT grants
      FROM jsonb_array_elements(project_file_readers(NULL,NULL,ARRAY[target])) item
     WHERE item->>0=target::text;
    IF ARRAY(SELECT (r->>1)::integer FROM jsonb_array_elements(grants) r
            WHERE NOT (r->>0)::boolean ORDER BY 1)
        <> ARRAY(SELECT unnest(humans) ORDER BY 1)
    OR ARRAY(SELECT (r->>1)::integer FROM jsonb_array_elements(grants) r
            WHERE (r->>0)::boolean ORDER BY 1)
        <> ARRAY(SELECT unnest(bots) ORDER BY 1) THEN
        RAISE EXCEPTION 'Unexpected event recipients at %',stage;
    END IF;
    IF EXISTS(SELECT FROM dream_event_occurrences WHERE resource_key=target) THEN
        RAISE EXCEPTION 'Access maintenance published an event at %',stage;
    END IF;
END $$;

CREATE FUNCTION pg_temp.check_file_source(present boolean, stage text)
RETURNS void LANGUAGE plpgsql AS $$
BEGIN
    IF present IS DISTINCT FROM true THEN
        RAISE EXCEPTION 'Missing file grant at %',stage;
    END IF;
END $$;

INSERT INTO users(email,hashed_password,is_active)
VALUES('team@example.invalid','synthetic',true)
RETURNING id AS colleague \gset
INSERT INTO agent_groups(name)
VALUES('Team')
RETURNING id AS team \gset
INSERT INTO share_grants(id,share_id,team_id)
VALUES(gen_random_uuid(),:'policy',:team);
INSERT INTO team_users(team_id,user_id)
VALUES(:team,:colleague);
INSERT INTO agent_teams(team_id,agent_id)
VALUES(:team,:bot);

SELECT pg_temp.check_file_readers(:'file', ARRAY[:person,:colleague], ARRAY[:bot], 'team grant');
INSERT INTO agent_groups(name) VALUES('Second team') RETURNING id AS second_team \gset
INSERT INTO share_grants(id,share_id,team_id)
VALUES(gen_random_uuid(),:'policy',:second_team);
INSERT INTO team_users(team_id,user_id) VALUES(:second_team,:colleague);
INSERT INTO agent_teams(team_id,agent_id) VALUES(:second_team,:bot);
DELETE FROM team_users WHERE team_id=:team AND user_id=:colleague;
DELETE FROM agent_teams WHERE team_id=:team AND agent_id=:bot;
SELECT pg_temp.check_file_readers(:'file', ARRAY[:person,:colleague], ARRAY[:bot], 'second team retained');
DELETE FROM team_users WHERE team_id=:second_team AND user_id=:colleague;
DELETE FROM agent_teams WHERE team_id=:second_team AND agent_id=:bot;
SELECT pg_temp.check_file_readers(:'file', ARRAY[:person], '{}', 'team departure');

INSERT INTO team_users(team_id,user_id) VALUES(:team,:colleague);
INSERT INTO agent_teams(team_id,agent_id) VALUES(:team,:bot);
INSERT INTO share_grants(id,share_id,user_id) VALUES(gen_random_uuid(),:'policy',:colleague);
SELECT pg_temp.check_file_readers(:'file', ARRAY[:person,:colleague], ARRAY[:bot], 'direct and inherited');
DELETE FROM share_grants WHERE share_id=:'policy' AND team_id=:team;
SELECT pg_temp.check_file_readers(:'file', ARRAY[:person,:colleague], '{}', 'direct grant retained');
SELECT refresh_share_access(ARRAY[:'policy'::uuid]);
SELECT pg_temp.check_file_readers(:'file', ARRAY[:person,:colleague], '{}', 'grant projection rebuilt');
DELETE FROM share_grants WHERE share_id=:'policy' AND user_id=:colleague;
SELECT pg_temp.check_file_readers(:'file', ARRAY[:person], '{}', 'last direct grant removed');

INSERT INTO project_task_comments(task_id,content,author_user_id)
VALUES(:task,'Note',:person)
RETURNING id AS note \gset
SELECT gen_random_uuid() AS link \gset
INSERT INTO file_aliases(id,file_id,uri)
VALUES(gen_random_uuid(),:'file','task-attachment://'||:'link');
INSERT INTO project_task_attachments(id,task_id,comment_id,resource_uri)
VALUES(:'link',:task,:'note','file://'||:'file');
UPDATE project_task_attachments SET deleted_at=now() WHERE id=:'file';
DELETE FROM file_aliases WHERE uri='file://'||:'file';

SELECT pg_temp.check_file_readers(:'file', ARRAY[:person], '{}', 'note only');
UPDATE project_task_comments SET deleted_at=now() WHERE id=:'note';
SELECT pg_temp.check_file_readers(:'file', '{}', '{}', 'note deleted');
UPDATE project_task_comments SET deleted_at=NULL WHERE id=:'note';
SELECT pg_temp.check_file_readers(:'file', ARRAY[:person], '{}', 'note restored');
UPDATE users SET is_active=false WHERE id=:person;
SELECT pg_temp.check_file_readers(:'file', '{}', '{}', 'account suspended');
UPDATE users SET is_active=true WHERE id=:person;
SELECT pg_temp.check_file_readers(:'file', ARRAY[:person], '{}', 'account restored');

INSERT INTO share_configs(id,resource_kind)
VALUES(gen_random_uuid(),'document')
RETURNING id AS docshare \gset
INSERT INTO documents(id,title,provider_code,resource_id,content_hash,share_id,share_kind,owner_user_id,content,metadata)
VALUES(gen_random_uuid(),'Example','native',gen_random_uuid(),repeat('a',64),:'docshare','document',:person,'',
    jsonb_build_object('document_attachments',jsonb_build_array(jsonb_build_object(
        'id',:'file'::uuid,'name','a','media_type','text/plain','size_bytes',1,'created_at',now()))))
RETURNING id AS doc \gset
INSERT INTO file_aliases(id,file_id,uri)
VALUES(gen_random_uuid(),:'file','document://'||:'doc'||'/attachments/'||:'file');
INSERT INTO document_attachments(id,document_id,active)
VALUES(:'file',:'doc',true);

UPDATE projects SET deleted_at=now() WHERE id=:project;
SELECT pg_temp.check_file_readers(:'file', ARRAY[:person], '{}', 'document retained');
INSERT INTO share_grants(id,share_id,agent_id,can_write)
VALUES(gen_random_uuid(),:'docshare',:bot,false);
SELECT pg_temp.check_file_readers(:'file', ARRAY[:person], ARRAY[:bot], 'document agent grant');

INSERT INTO connections(service_id,agent_id,active) SELECT id,:bot,true FROM services WHERE code='chat'
RETURNING id AS conn, service_id AS svc \gset
INSERT INTO messenger_rooms(id,connection_id,external_id,label,conversation_type)
VALUES(gen_random_uuid(),:conn,'sample','Room','text')
RETURNING id AS room \gset
INSERT INTO messenger_users(id,service_id,external_id,galaris_user_id)
VALUES(gen_random_uuid(),:svc,'reader',:person)
RETURNING id AS member \gset
INSERT INTO messenger_room_users(room_id,user_id)
VALUES(:'room',:'member');
INSERT INTO messenger_files(id,connection_id)
VALUES(:'file',:conn);
INSERT INTO messenger_messages(id,connection_id,platform,remote_message_id,direction,messenger_room_id)
VALUES(gen_random_uuid(),:conn,'internal','synthetic','inbound',:'room')
RETURNING id AS msg \gset
INSERT INTO file_aliases(id,file_id,uri)
VALUES(gen_random_uuid(),:'file','chat://sample/'||:'file');
INSERT INTO messenger_message_files(message_id,file_id,position)
VALUES(:'msg',:'file',0);

SELECT pg_temp.check_file_readers(:'file', ARRAY[:person], ARRAY[:bot], 'chat and document');
SELECT pg_temp.check_file_source(EXISTS(SELECT FROM file_agent_access
    WHERE file_id=:'file' AND agent_id=:bot AND via_document AND via_chat), 'combined agent grants');
DELETE FROM share_grants WHERE share_id=:'docshare' AND agent_id=:bot;
SELECT pg_temp.check_file_source(EXISTS(SELECT FROM file_agent_access
    WHERE file_id=:'file' AND agent_id=:bot AND NOT via_document AND via_chat), 'chat survives document revocation');
UPDATE document_attachments SET active=false WHERE id=:'file';
SELECT pg_temp.check_file_readers(:'file', ARRAY[:person], ARRAY[:bot], 'chat only');
DELETE FROM messenger_room_users WHERE room_id=:'room';
SELECT pg_temp.check_file_readers(:'file', '{}', ARRAY[:bot], 'member left');
UPDATE messenger_messages SET deleted_at=now() WHERE id=:'msg';
SELECT pg_temp.check_file_readers(:'file', '{}', '{}', 'last message removed');

INSERT INTO share_configs(id,resource_kind)
VALUES(gen_random_uuid(),'document')
RETURNING id AS data_share \gset
INSERT INTO documents(id,title,provider_code,resource_id,content_hash,share_id,share_kind,
    owner_user_id,content,document_format,media_type,content_profile_version)
VALUES(gen_random_uuid(),'Data','native',gen_random_uuid(),repeat('a',64),:'data_share',
    'document',:person,'{}','data','application/json',NULL)
RETURNING id AS data_document \gset
INSERT INTO dataset_attachments(id,dataset_id,uri,name,media_type,sha256,file_id)
VALUES(gen_random_uuid(),:'data_document','file://'||:'file','a','text/plain',repeat('a',64),:'file')
RETURNING id AS data_link \gset
INSERT INTO file_aliases(id,file_id,uri)
VALUES(gen_random_uuid(),:'file','data://'||:'data_document'||'/attachments/'||:'data_link');
SELECT pg_temp.check_file_readers(:'file', ARRAY[:person], '{}', 'data document');
UPDATE dataset_attachments SET deleted_at=now() WHERE id=:'data_link';
SELECT pg_temp.check_file_readers(:'file', '{}', '{}', 'data attachment removed');

INSERT INTO share_configs(id,resource_kind) VALUES(gen_random_uuid(),'process')
RETURNING id AS run_share \gset
INSERT INTO process_definitions(agent_id,service_id,engine_process_id,label,code,share_id,share_kind)
SELECT :bot,id,gen_random_uuid(),'Synthetic run','synthetic-'||gen_random_uuid(),:'run_share','process'
FROM services WHERE code='process' RETURNING id AS definition \gset
INSERT INTO process_runs(id,process_id,launcher_agent_id,engine_code,correlation_id,callback_token,status)
VALUES(gen_random_uuid(),:definition,:bot,'galaris',gen_random_uuid(),gen_random_uuid(),'success')
RETURNING id AS run \gset
INSERT INTO process_run_files(id,run_id,file_id,uri)
VALUES(gen_random_uuid(),:'run',:'file','galaris://processes/runs/'||:'run'||'/attachments/'||:'file');
INSERT INTO share_grants(id,share_id,user_id,can_write)
VALUES(gen_random_uuid(),:'run_share',:colleague,false);
SELECT pg_temp.check_file_source(EXISTS(SELECT FROM file_user_access
    WHERE file_id=:'file' AND user_id=:colleague AND in_process AND NOT (via_task OR via_document OR via_chat)),
    'native run only');
UPDATE process_runs SET deleted_at=now() WHERE id=:'run';
SELECT pg_temp.check_file_readers(:'file', '{}', '{}', 'run removed');
ROLLBACK;
