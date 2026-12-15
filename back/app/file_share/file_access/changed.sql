() RETURNS trigger LANGUAGE plpgsql SET search_path = pg_catalog, public AS $$
DECLARE
    keys uuid[];
    shares uuid[];
    rooms uuid[];
    tasks integer[];
    projects_changed integer[];
    identities uuid[];
    accounts integer[];
    services_changed integer[];
    person integer;
    bot integer;
BEGIN
    -- Serialize a new binding with changes to its parent before taking the
    -- file snapshot. A concurrent revocation may not yet see the new link.
    IF TG_TABLE_NAME='project_task_attachments' AND TG_OP<>'DELETE' THEN
        PERFORM t.id FROM project_tasks t WHERE t.id=NEW.task_id FOR SHARE;
        PERFORM c.id FROM project_tasks t LEFT JOIN projects p ON p.id=t.project_id
            JOIN share_configs c ON c.id=coalesce(p.share_id,t.share_id)
            WHERE t.id=NEW.task_id FOR SHARE OF c;
    ELSIF TG_TABLE_NAME='document_attachments' AND TG_OP<>'DELETE' THEN
        PERFORM d.id FROM documents d JOIN share_configs c ON c.id=d.share_id
            WHERE d.id=NEW.document_id FOR SHARE OF d,c;
    ELSIF TG_TABLE_NAME='dataset_attachments' AND TG_OP<>'DELETE' THEN
        PERFORM d.id FROM documents d JOIN share_configs c ON c.id=d.share_id
            WHERE d.id=NEW.dataset_id FOR SHARE OF d,c;
    ELSIF TG_TABLE_NAME='process_run_files' AND TG_OP<>'DELETE' THEN
        PERFORM d.id FROM process_runs r JOIN process_definitions d ON d.id=r.process_id
            JOIN share_configs c ON c.id=d.share_id WHERE r.id=NEW.run_id FOR SHARE OF r,d,c;
    ELSIF TG_TABLE_NAME='messenger_message_files' AND TG_OP<>'DELETE' THEN
        PERFORM r.id FROM messenger_messages m JOIN messenger_rooms r ON r.id=m.messenger_room_id
            WHERE m.id=NEW.message_id FOR SHARE OF r,m;
    END IF;
    IF TG_TABLE_NAME IN ('files','messenger_files','document_attachments') THEN
        keys := ARRAY[OLD.id,NEW.id];
    ELSIF TG_TABLE_NAME IN ('file_aliases','file_owners','process_run_files','messenger_message_files','dataset_attachments') THEN
        keys := ARRAY[OLD.file_id,NEW.file_id];
    ELSIF TG_TABLE_NAME='project_task_attachments' THEN
        keys := ARRAY(SELECT file_id FROM file_aliases WHERE uri=ANY(ARRAY[
            'file://'||OLD.id,'file://'||NEW.id,'task-attachment://'||OLD.id,'task-attachment://'||NEW.id]));
    ELSIF TG_TABLE_NAME='project_task_comments' THEN
        keys := ARRAY(SELECT file_id FROM task_file_bindings WHERE comment_id=NEW.id
            UNION SELECT b.file_id FROM project_task_attachments a JOIN file_aliases b
                ON b.uri IN ('file://'||a.id,'task-attachment://'||a.id) WHERE a.comment_id=OLD.id);
    ELSIF TG_TABLE_NAME='project_tasks' THEN
        tasks := ARRAY[NEW.id];
    ELSIF TG_TABLE_NAME='projects' THEN
        projects_changed := ARRAY[NEW.id];
    ELSIF TG_TABLE_NAME='share_effective_access' THEN
        IF TG_LEVEL='STATEMENT' THEN
            shares := ARRAY(SELECT DISTINCT share_id FROM changed_readers);
            IF cardinality(shares)=0 THEN RETURN NULL; END IF;
        ELSE
            shares := ARRAY[OLD.share_id,NEW.share_id];
        END IF;
    ELSIF TG_TABLE_NAME='documents' THEN
        keys := ARRAY(SELECT id FROM document_attachments WHERE document_id=NEW.id
            UNION SELECT file_id FROM dataset_attachments WHERE dataset_id=NEW.id AND deleted_at IS NULL);
    ELSIF TG_TABLE_NAME='process_runs' THEN
        keys := ARRAY(SELECT file_id FROM process_run_files WHERE run_id=NEW.id AND deleted_at IS NULL);
    ELSIF TG_TABLE_NAME='process_definitions' THEN
        keys := ARRAY(SELECT l.file_id FROM process_run_files l JOIN process_runs r ON r.id=l.run_id
            WHERE r.process_id=NEW.id AND l.deleted_at IS NULL);
    ELSIF TG_TABLE_NAME='messenger_messages' THEN
        keys := ARRAY(SELECT file_id FROM messenger_message_files WHERE message_id=NEW.id);
    ELSIF TG_TABLE_NAME='messenger_room_users' THEN
        rooms := ARRAY[OLD.room_id,NEW.room_id];
        PERFORM id FROM messenger_rooms WHERE id=ANY(rooms) ORDER BY id FOR NO KEY UPDATE;
    ELSIF TG_TABLE_NAME='messenger_rooms' THEN
        rooms := ARRAY[NEW.id];
    ELSIF TG_TABLE_NAME='messenger_users' THEN
        identities := ARRAY[NEW.id];
    ELSIF TG_TABLE_NAME='connections' THEN
        accounts := ARRAY[NEW.id];
    ELSIF TG_TABLE_NAME='services' THEN
        services_changed := ARRAY[NEW.id];
    ELSIF TG_TABLE_NAME='users' THEN
        person := NEW.id;
    ELSIF TG_TABLE_NAME='agents' THEN
        bot := NEW.id;
        keys := ARRAY(SELECT file_id FROM file_owners WHERE agent_id=bot);
    END IF;

    IF shares IS NOT NULL OR tasks IS NOT NULL OR projects_changed IS NOT NULL THEN
        keys := ARRAY(
            WITH RECURSIVE affected(id) AS (
                SELECT t.id FROM project_tasks t LEFT JOIN projects p ON p.id=t.project_id
                WHERE t.id=ANY(tasks) OR t.project_id=ANY(projects_changed)
                    OR p.share_id=ANY(shares) OR t.share_id=ANY(shares)
                UNION
                SELECT t.id FROM project_tasks t JOIN affected a ON a.id=t.parent_id
            )
            SELECT b.file_id FROM task_file_bindings b JOIN affected t ON t.id=b.task_id
            UNION SELECT l.file_id FROM process_run_files l JOIN process_runs r ON r.id=l.run_id
                JOIN process_definitions d ON d.id=r.process_id
                WHERE d.share_id=ANY(shares) AND l.deleted_at IS NULL
            UNION SELECT a.id FROM document_attachments a JOIN documents d ON d.id=a.document_id
                WHERE d.share_id=ANY(shares)
            UNION SELECT a.file_id FROM dataset_attachments a JOIN documents d ON d.id=a.dataset_id
                WHERE a.deleted_at IS NULL AND d.share_id=ANY(shares)
        );
    END IF;
    IF person IS NOT NULL OR identities IS NOT NULL OR bot IS NOT NULL THEN
        rooms := ARRAY(SELECT m.room_id FROM messenger_room_users m JOIN messenger_users u ON u.id=m.user_id
            WHERE u.agent_id=bot OR u.galaris_user_id=person OR u.id=ANY(identities)
                OR (u.galaris_user_id IS NULL AND u.external_id='user:'||person));
    END IF;
    IF accounts IS NOT NULL OR services_changed IS NOT NULL OR bot IS NOT NULL THEN
        rooms := rooms || ARRAY(SELECT r.id FROM messenger_rooms r JOIN connections c ON c.id=r.connection_id
            WHERE c.id=ANY(accounts) OR c.service_id=ANY(services_changed) OR c.agent_id=bot);
    END IF;
    IF cardinality(rooms)>0 THEN
        keys := keys || ARRAY(SELECT l.file_id FROM messenger_message_files l
            JOIN messenger_messages m ON m.id=l.message_id WHERE m.messenger_room_id=ANY(rooms));
    END IF;
    PERFORM refresh_file_access(array_remove(keys,NULL));
    RETURN NULL;
END $$
