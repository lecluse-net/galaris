-- DbAdmin owns the transaction. Preserve the policy of each previously
-- independent account rather than granting the entire destination family.
DO $migration$
DECLARE
    names constant jsonb := '{
        "audio_transcribe":["audio","ask","enabled"],
        "image_generate":["image","ask","ask"],
        "image_read":["image","ask","enabled"],
        "image_from_pdf":["image","ask","ask"],
        "audio_listen":[null,null,"enabled"], "video_read":[null,null,"enabled"],
        "sound_generate":[null,null,"ask"], "music_generate":[null,null,"ask"],
        "video_generate":[null,null,"ask"], "multimedia_get_run":[null,null,"ask"],
        "search_web":["search","ask","ask"],
        "browser_open":[null,null,"ask"], "browser_navigate":[null,null,"ask"],
        "browser_content":[null,null,"enabled"], "browser_screenshot":[null,null,"enabled"],
        "browser_click":[null,null,"ask"], "browser_type":[null,null,"ask"],
        "browser_press":[null,null,"ask"], "browser_scroll":[null,null,"enabled"],
        "browser_back":[null,null,"enabled"], "browser_close":[null,null,"enabled"]
    }';
    previous_row_security text := current_setting('row_security');
    family text;
    destination public.services%ROWTYPE;
    source public.services%ROWTYPE;
    sources text[];
    source_ids integer[];
    old_connections integer[];
    old_globals jsonb;
    target_globals jsonb;
    account record;
    rule record;
    tool record;
    dependency record;
    target_id integer;
    target_active boolean;
    activate boolean;
    source_id integer;
    origin_id integer;
    origin_active boolean;
    previous text;
    existing text;
    explicit boolean;
    linked boolean;
    retired_global_policies integer[];
    retired_local_policies integer[];
    parent_ids integer[];
BEGIN
    PERFORM set_config('row_security', 'off', true);
    PERFORM id FROM public.services WHERE code IN ('audio','image','search','multimedia','browser')
        ORDER BY id FOR UPDATE;
    FOREACH family IN ARRAY ARRAY['multimedia','browser'] LOOP
        sources := CASE family WHEN 'multimedia' THEN ARRAY['audio','image'] ELSE ARRAY['search'] END;
        SELECT coalesce(array_agg(id), '{}') INTO source_ids FROM public.services WHERE code=ANY(sources);
        IF cardinality(source_ids) = 0 THEN
            CONTINUE;
        END IF;
        SELECT * INTO destination FROM public.services WHERE code=family;
        IF NOT FOUND THEN
            RAISE EXCEPTION 'Cannot merge legacy Service family: missing destination %', family;
        END IF;
        FOR source IN SELECT * FROM public.services WHERE id=ANY(source_ids) LOOP
            IF NOT source.can_disable OR source.file_indexing_mode <> 'excluded'
                OR source.capabilities <> '[]'::jsonb
                OR EXISTS (SELECT FROM unnest(ARRAY[source.icon,source.catalog,source.mcp_config,
                    source.rest_config,source.file_share_config,source.messenger_config,source.listener_config,
                    source.mail_config,source.calendar_config,source.work_config]) AS field(value)
                    WHERE NULLIF(value, 'null'::jsonb) IS NOT NULL)
                OR coalesce(NULLIF(source.global_params,'null'::jsonb),'{}'::jsonb) <> '{}'::jsonb
                OR source.connection_schema NOT IN ('{}'::jsonb,'{"params":{}}'::jsonb)
                OR jsonb_typeof(source.conversation_tools) IS DISTINCT FROM 'object'
                OR EXISTS (SELECT FROM jsonb_each(CASE WHEN jsonb_typeof(source.conversation_tools) = 'object'
                        THEN source.conversation_tools ELSE '{}'::jsonb END) WHERE value <> '[]'::jsonb) THEN
                RAISE EXCEPTION 'Cannot merge legacy Service family: custom source settings require a destination';
            END IF;
        END LOOP;

        -- Fence foreign-key and policy writes affecting these identities.
        PERFORM id FROM public.connections WHERE service_id=ANY(source_ids) OR service_id=destination.id
            ORDER BY id FOR UPDATE;
        IF EXISTS (SELECT FROM public.connections WHERE (service_id=ANY(source_ids) OR service_id=destination.id)
                   AND singleton_key IS DISTINCT FROM 0) THEN
            RAISE EXCEPTION 'Cannot merge legacy Service family: ambiguous account slots';
        END IF;
        SELECT coalesce(array_agg(id), '{}') INTO old_connections
            FROM public.connections WHERE service_id=ANY(source_ids);
        PERFORM id FROM public.service_function_state WHERE service_id=ANY(source_ids) OR service_id=destination.id
            ORDER BY id FOR UPDATE;
        PERFORM policy.id FROM public.connection_function_state policy JOIN public.connections c ON c.id=policy.connection_id
            WHERE c.service_id=ANY(source_ids) OR c.service_id=destination.id ORDER BY policy.id FOR UPDATE OF policy;
        PERFORM auth.id FROM public.service_action_authorizations auth
            WHERE auth.service_id=ANY(source_ids) OR auth.connection_id=ANY(old_connections)
            ORDER BY auth.id FOR UPDATE;

        IF EXISTS (SELECT FROM public.connection_params WHERE connection_id=ANY(old_connections)) THEN
            RAISE EXCEPTION 'Cannot merge legacy Service family: unmapped account parameter';
        END IF;
        IF EXISTS (SELECT FROM public.connection_function_state policy
                JOIN public.connections c ON c.id=policy.connection_id JOIN public.services s ON s.id=c.service_id
                WHERE policy.connection_id=ANY(old_connections) AND (policy.capability_kind <> 'tool'
                    OR (names->policy.function_name->>0) IS DISTINCT FROM s.code)) THEN
            RAISE EXCEPTION 'Cannot merge legacy Service family: unmapped local function policy';
        END IF;
        IF EXISTS (SELECT FROM public.service_action_authorizations auth
                LEFT JOIN public.connections c ON c.id=auth.connection_id
                JOIN public.services s ON s.id=coalesce(auth.service_id,c.service_id)
                WHERE (auth.service_id=ANY(source_ids) OR auth.connection_id=ANY(old_connections))
                    AND (auth.capability_kind <> 'tool' OR (names->auth.capability_name->>0) IS DISTINCT FROM s.code
                         OR (c.id IS NOT NULL AND (c.service_id <> s.id OR c.agent_id <> auth.agent_id)))) THEN
            RAISE EXCEPTION 'Cannot merge legacy Service family: ambiguous authorization scope';
        END IF;
        IF EXISTS (SELECT FROM public.service_action_authorizations auth WHERE
                (auth.service_id=ANY(source_ids) OR auth.connection_id=ANY(old_connections))
                AND (auth.status='executing' OR auth.dispatch_claimed_at IS NOT NULL AND auth.status IN ('pending','approved'))) THEN
            RAISE EXCEPTION 'Cannot merge legacy Service family: action dispatch is still in progress';
        END IF;

        old_globals := '{}'::jsonb;
        SELECT coalesce(jsonb_object_agg(function_name,coalesce(state,CASE WHEN enabled THEN 'enabled' ELSE 'disabled' END)),'{}')
            INTO target_globals FROM public.service_function_state WHERE service_id=destination.id AND capability_kind='tool';
        FOR rule IN SELECT policy.*, s.code AS source_code,
                          coalesce(policy.state,CASE WHEN policy.enabled THEN 'enabled' ELSE 'disabled' END) AS effective
                FROM public.service_function_state policy JOIN public.services s ON s.id=policy.service_id
                WHERE policy.service_id=ANY(source_ids) ORDER BY policy.id LOOP
            IF rule.capability_kind <> 'tool' OR (names->rule.function_name->>0) IS DISTINCT FROM rule.source_code THEN
                RAISE EXCEPTION 'Cannot merge legacy Service family: unmapped global function policy';
            END IF;
            old_globals := old_globals || jsonb_build_object(rule.function_name,rule.effective);
            IF target_globals ? rule.function_name AND (target_globals->>rule.function_name) <> rule.effective THEN
                RAISE EXCEPTION 'Cannot merge legacy Service family: conflicting global function policy';
            END IF;
            -- An enabled or on-demand Audio rule only applied to that opt-in
            -- Service. Moving it globally would activate Audio on other accounts.
            IF NOT (target_globals ? rule.function_name) AND (rule.source_code <> 'audio' OR rule.effective='disabled') THEN
                UPDATE public.service_function_state SET service_id=destination.id WHERE id=rule.id;
                target_globals := target_globals || jsonb_build_object(rule.function_name,rule.effective);
            END IF;
        END LOOP;

        FOR account IN SELECT a.id, a.deleted_at FROM public.agents a WHERE EXISTS (
                    SELECT FROM public.connections c WHERE c.agent_id=a.id
                    AND (c.service_id=ANY(source_ids) OR c.service_id=destination.id)
                ) OR EXISTS (
                    SELECT FROM public.service_action_authorizations auth WHERE auth.agent_id=a.id
                    AND (auth.service_id=ANY(source_ids) OR auth.connection_id=ANY(old_connections))
                ) ORDER BY a.id LOOP
            SELECT id, active INTO target_id, target_active FROM public.connections
                WHERE service_id=destination.id AND agent_id=account.id AND singleton_key=0;
            activate := account.deleted_at IS NULL AND NOT coalesce(target_active,false) AND EXISTS (
                SELECT FROM public.connections c WHERE c.agent_id=account.id AND c.service_id=ANY(source_ids) AND c.active);
            IF target_id IS NULL THEN
                INSERT INTO public.connections(service_id,agent_id,active,singleton_key)
                    VALUES (destination.id,account.id,activate,0) RETURNING id INTO target_id;
            ELSIF activate THEN
                UPDATE public.connections SET active=true WHERE id=target_id;
            END IF;
            target_active := coalesce(target_active,false) OR activate;
            FOR tool IN SELECT key AS function_name, value->>0 AS source_code,
                             value->>1 AS old_default, value->>2 AS new_default FROM jsonb_each(names)
                         WHERE (family='browser')=(key='search_web' OR starts_with(key,'browser_'))
                         ORDER BY key LOOP
                SELECT id INTO source_id FROM public.services WHERE code=tool.source_code AND id=ANY(source_ids);
                explicit := false;
                IF source_id IS NULL THEN
                    -- Existing destination functions must not become available
                    -- merely because a different historical account was active.
                    IF NOT activate THEN CONTINUE; END IF;
                    previous := 'disabled';
                ELSE
                    SELECT id, active INTO origin_id, origin_active FROM public.connections
                        WHERE service_id=source_id AND agent_id=account.id;
                    IF origin_id IS NULL AND account.deleted_at IS NOT NULL THEN CONTINUE; END IF;
                    SELECT coalesce(state,CASE WHEN enabled THEN 'enabled' ELSE 'disabled' END) INTO previous
                        FROM public.connection_function_state WHERE connection_id=origin_id
                        AND function_name=tool.function_name AND capability_kind='tool';
                    explicit := FOUND;
                    IF coalesce(origin_active,false) THEN
                        previous := coalesce(previous,old_globals->>tool.function_name,tool.old_default);
                    ELSE
                        IF explicit AND previous <> 'disabled' AND target_active THEN
                            RAISE EXCEPTION 'Cannot merge legacy Service family: inactive source has an eligible local function policy';
                        END IF;
                        previous := 'disabled';
                    END IF;
                END IF;
                SELECT coalesce(state,CASE WHEN enabled THEN 'enabled' ELSE 'disabled' END) INTO existing
                    FROM public.connection_function_state WHERE connection_id=target_id
                    AND function_name=tool.function_name AND capability_kind='tool';
                IF FOUND THEN
                    IF existing <> previous THEN
                        RAISE EXCEPTION 'Cannot merge legacy Service family: conflicting local function policy';
                    END IF;
                ELSIF explicit OR previous <> coalesce(target_globals->>tool.function_name,tool.new_default) THEN
                    INSERT INTO public.connection_function_state(connection_id,function_name,capability_kind,enabled,state)
                        VALUES (target_id,tool.function_name,'tool',previous='enabled',previous);
                END IF;
            END LOOP;
        END LOOP;

        -- Moving a receipt is safe, but an unfinished approval was signed for
        -- another Service and connection and must not authorize dispatch.
        UPDATE public.service_action_authorizations auth SET service_id=destination.id,connection_id=c.id,
            status=CASE WHEN auth.status IN ('pending','approved') THEN 'invalidated' ELSE auth.status END,
            encrypted_arguments=CASE WHEN auth.status IN ('pending','approved') THEN NULL ELSE auth.encrypted_arguments END,
            notification_due_at=CASE WHEN auth.status IN ('pending','approved') THEN NULL ELSE auth.notification_due_at END,
            wake_due_at=CASE WHEN auth.status IN ('pending','approved') THEN transaction_timestamp() ELSE auth.wake_due_at END,
            finished_at=CASE WHEN auth.status IN ('pending','approved') THEN transaction_timestamp() ELSE auth.finished_at END
          FROM public.connections c WHERE c.service_id=destination.id AND c.agent_id=auth.agent_id AND c.singleton_key=0
            AND (auth.service_id=ANY(source_ids) OR auth.connection_id=ANY(old_connections));

        SELECT coalesce(array_agg(id),'{}') INTO retired_global_policies
            FROM public.service_function_state WHERE service_id=ANY(source_ids);
        SELECT coalesce(array_agg(id),'{}') INTO retired_local_policies
            FROM public.connection_function_state WHERE connection_id=ANY(old_connections);
        IF EXISTS (SELECT FROM public.messenger_messages WHERE service_id=ANY(source_ids))
            OR EXISTS (SELECT FROM public.messenger_interactions WHERE service_id=ANY(source_ids)) THEN
            RAISE EXCEPTION 'Cannot merge legacy Service family: unmapped Messenger data';
        END IF;
        FOR dependency IN SELECT fk.confrelid AS parent, n.nspname AS namespace, c.relname AS relation,
                          child.attname AS field, p.attname AS parent_key, cardinality(fk.conkey) AS fields
            FROM pg_catalog.pg_constraint fk JOIN pg_catalog.pg_class c ON c.oid=fk.conrelid
            JOIN pg_catalog.pg_namespace n ON n.oid=c.relnamespace
            CROSS JOIN LATERAL unnest(fk.conkey,fk.confkey) AS key(child_key,parent_key)
            JOIN pg_catalog.pg_attribute child ON child.attrelid=fk.conrelid AND child.attnum=key.child_key
            JOIN pg_catalog.pg_attribute p ON p.attrelid=fk.confrelid AND p.attnum=key.parent_key
            WHERE fk.contype='f' AND fk.confrelid IN ('public.services'::regclass,'public.connections'::regclass,
                'public.service_function_state'::regclass,'public.connection_function_state'::regclass) LOOP
            IF dependency.fields=1 AND dependency.parent_key='id' AND dependency.namespace='public' AND (
                 (dependency.parent='public.services'::regclass AND dependency.field='service_id'
                    AND dependency.relation IN ('connections','service_function_state'))
                 OR (dependency.parent='public.connections'::regclass AND dependency.field='connection_id'
                    AND dependency.relation='connection_function_state')) THEN CONTINUE; END IF;
            parent_ids := CASE dependency.parent WHEN 'public.services'::regclass THEN source_ids
                WHEN 'public.connections'::regclass THEN old_connections
                WHEN 'public.service_function_state'::regclass THEN retired_global_policies
                ELSE retired_local_policies END;
            IF cardinality(parent_ids)=0 THEN CONTINUE; END IF;
            IF dependency.parent_key <> 'id' THEN
                RAISE EXCEPTION 'Cannot merge legacy Service family: unmapped foreign key target';
            END IF;
            EXECUTE format('SELECT EXISTS(SELECT FROM %I.%I WHERE %I=ANY($1))',
                dependency.namespace, dependency.relation, dependency.field) INTO linked USING parent_ids;
            IF linked THEN
                RAISE EXCEPTION 'Cannot merge legacy Service family: an unmapped relation still references the legacy identity';
            END IF;
        END LOOP;
        DELETE FROM public.connections WHERE id=ANY(old_connections);
        DELETE FROM public.services WHERE id=ANY(source_ids);
    END LOOP;
    PERFORM set_config('row_security', previous_row_security, true);
END
$migration$;
