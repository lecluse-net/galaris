-- Port of the Voice branch of app.services.builtin_merge._merge_service.
-- Run inside the same transaction as the following Conversation transfer.
DO $voice_transfer$
DECLARE
    origin public.services%ROWTYPE;
    destination public.services%ROWTYPE;
    old_connections integer[];
    tools constant text[] := ARRAY['voice_call_start', 'voice_call_stop', 'voice_call_list'];
    account record;
    dependency record;
    linked boolean;
    target_id integer;
    tool text;
    result_state text;
    source_state text;
    inherited_state text;
    target_global text;
    explicit_state text;
    origin_globals jsonb;
BEGIN
    PERFORM id FROM public.services WHERE code IN ('voice', 'conversation', 'chat') ORDER BY id FOR UPDATE;
    SELECT * INTO origin FROM public.services WHERE code = 'voice';
    IF NOT FOUND THEN
        RETURN;
    END IF;
    IF NOT origin.can_disable OR origin.file_indexing_mode <> 'excluded'
       OR origin.capabilities <> '[]'::jsonb
       OR NULLIF(origin.icon, 'null'::jsonb) IS NOT NULL OR NULLIF(origin.catalog, 'null'::jsonb) IS NOT NULL
       OR NULLIF(origin.mcp_config, 'null'::jsonb) IS NOT NULL OR NULLIF(origin.rest_config, 'null'::jsonb) IS NOT NULL
       OR NULLIF(origin.file_share_config, 'null'::jsonb) IS NOT NULL OR NULLIF(origin.messenger_config, 'null'::jsonb) IS NOT NULL
       OR NULLIF(origin.listener_config, 'null'::jsonb) IS NOT NULL OR NULLIF(origin.mail_config, 'null'::jsonb) IS NOT NULL
       OR NULLIF(origin.calendar_config, 'null'::jsonb) IS NOT NULL OR NULLIF(origin.work_config, 'null'::jsonb) IS NOT NULL
       OR coalesce(NULLIF(origin.global_params, 'null'::jsonb), '{}'::jsonb) <> '{}'::jsonb
       OR origin.connection_schema NOT IN ('{}'::jsonb, '{"params":{}}'::jsonb)
       OR jsonb_typeof(origin.conversation_tools) IS DISTINCT FROM 'object'
       OR EXISTS (SELECT FROM jsonb_each(CASE WHEN jsonb_typeof(origin.conversation_tools) = 'object'
                    THEN origin.conversation_tools ELSE '{}'::jsonb END) WHERE value <> '[]'::jsonb) THEN
        RAISE EXCEPTION 'Cannot merge Voice: custom Service settings require an explicit destination';
    END IF;

    SELECT * INTO destination FROM public.services WHERE code IN ('conversation', 'chat')
        ORDER BY code = 'conversation' DESC LIMIT 1;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'Cannot merge Voice: no canonical Conversation or Chat destination';
    END IF;
    IF destination.code = 'chat' AND (destination.messenger_config->>'service') IS DISTINCT FROM 'internal' THEN
        RAISE EXCEPTION 'Cannot merge Voice: Chat destination is not the native internal Service';
    END IF;

    PERFORM id FROM public.connections WHERE service_id IN (origin.id, destination.id) ORDER BY id FOR UPDATE;
    SELECT coalesce(array_agg(id), '{}'::integer[]) INTO old_connections FROM public.connections WHERE service_id = origin.id;
    IF cardinality(old_connections) = 0
       AND NOT EXISTS (SELECT FROM public.service_function_state WHERE service_id = origin.id)
       AND NOT EXISTS (SELECT FROM public.service_action_authorizations WHERE service_id = origin.id)
       AND (origin.label <> 'Voice' OR encode(sha256(convert_to(origin.description, 'UTF8')), 'hex') <>
            '5d1c2baa819f5ae27d14a5b10a8e08d4a036a9df142f8d5a971b79b70c14f909') THEN
        RAISE EXCEPTION 'Cannot merge Voice: the empty Service is not the recognized historical seed';
    END IF;
    IF EXISTS (SELECT FROM public.connections WHERE id = ANY(old_connections) AND singleton_key IS DISTINCT FROM 0) THEN
        RAISE EXCEPTION 'Cannot merge Voice: more than one connection slot may apply to an agent';
    END IF;
    PERFORM id FROM public.service_function_state WHERE service_id IN (origin.id, destination.id) ORDER BY id FOR UPDATE;
    PERFORM f.id FROM public.connection_function_state f JOIN public.connections c ON c.id = f.connection_id
        WHERE c.service_id IN (origin.id, destination.id) ORDER BY f.id FOR UPDATE OF f;
    PERFORM p.id FROM public.connection_params p JOIN public.connections c ON c.id = p.connection_id
        WHERE c.service_id IN (origin.id, destination.id) ORDER BY p.id FOR UPDATE OF p;
    PERFORM id FROM public.service_action_authorizations WHERE service_id = origin.id OR connection_id = ANY(old_connections)
        ORDER BY id FOR UPDATE;

    IF EXISTS (SELECT FROM public.connection_params WHERE connection_id = ANY(old_connections)) THEN
        RAISE EXCEPTION 'Cannot merge Voice: a connection parameter requires an explicit destination';
    END IF;
    IF EXISTS (SELECT FROM public.service_function_state f WHERE f.service_id = origin.id
                 AND (f.capability_kind <> 'tool' OR NOT (f.function_name = ANY(tools))))
       OR EXISTS (SELECT FROM public.connection_function_state f WHERE f.connection_id = ANY(old_connections)
                 AND (f.capability_kind <> 'tool' OR NOT (f.function_name = ANY(tools)))) THEN
        RAISE EXCEPTION 'Cannot merge Voice: an unknown function policy would be lost';
    END IF;
    IF EXISTS (SELECT FROM public.connection_function_state f JOIN public.connections c ON c.id = f.connection_id
               WHERE c.id = ANY(old_connections) AND NOT c.active
                 AND coalesce(f.state, CASE WHEN f.enabled THEN 'enabled' ELSE 'disabled' END) <> 'disabled') THEN
        RAISE EXCEPTION 'Cannot merge Voice: an inactive connection retains an enabled function policy';
    END IF;
    IF EXISTS (SELECT FROM public.service_action_authorizations a LEFT JOIN public.connections c ON c.id = a.connection_id
               WHERE (a.service_id = origin.id OR a.connection_id = ANY(old_connections))
                 AND (a.capability_kind <> 'tool' OR NOT (a.capability_name = ANY(tools))
                      OR (a.service_id IS NOT NULL AND a.service_id <> origin.id)
                      OR (c.id IS NOT NULL AND (c.service_id <> origin.id OR c.agent_id <> a.agent_id)))) THEN
        RAISE EXCEPTION 'Cannot merge Voice: an unknown authorization scope would be lost';
    END IF;
    IF EXISTS (SELECT FROM public.service_action_authorizations a
               WHERE (a.service_id = origin.id OR a.connection_id = ANY(old_connections))
                 AND (a.status = 'executing' OR (a.status IN ('pending', 'approved')
                      AND (a.expires_at IS NULL OR a.expires_at > transaction_timestamp())))) THEN
        RAISE EXCEPTION 'Cannot merge Voice: an action authorization is still in progress';
    END IF;

    -- Retiring a connection must not silently cascade into a different domain.
    -- Message and interaction Service identifiers are also denormalized.
    IF EXISTS (SELECT FROM public.messenger_messages WHERE service_id = origin.id)
       OR EXISTS (SELECT FROM public.messenger_interactions WHERE service_id = origin.id) THEN
        RAISE EXCEPTION 'Cannot merge Voice: the legacy Service still owns Messenger data';
    END IF;
    FOR dependency IN
        SELECT fk.confrelid AS parent, n.nspname AS namespace, c.relname AS relation,
               child.attname AS field, parent.attname AS parent_key
        FROM pg_catalog.pg_constraint fk
        JOIN pg_catalog.pg_class c ON c.oid = fk.conrelid
        JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
        CROSS JOIN LATERAL unnest(fk.conkey, fk.confkey) AS pair(child_key, parent_key)
        JOIN pg_catalog.pg_attribute child ON child.attrelid = fk.conrelid AND child.attnum = pair.child_key
        JOIN pg_catalog.pg_attribute parent ON parent.attrelid = fk.confrelid AND parent.attnum = pair.parent_key
        WHERE fk.contype = 'f' AND fk.confrelid IN ('public.services'::regclass, 'public.connections'::regclass)
          AND NOT (n.nspname = 'public' AND parent.attname = 'id' AND (
            (fk.confrelid = 'public.services'::regclass AND child.attname = 'service_id'
               AND c.relname IN ('connections', 'service_function_state', 'service_action_authorizations'))
            OR (fk.confrelid = 'public.connections'::regclass AND child.attname = 'connection_id'
               AND c.relname IN ('connection_function_state', 'service_action_authorizations'))))
          AND (fk.confrelid = 'public.services'::regclass OR cardinality(old_connections) > 0)
    LOOP
        IF dependency.parent_key <> 'id' THEN
            RAISE EXCEPTION 'Cannot merge Voice: unmapped foreign key target';
        END IF;
        EXECUTE format('SELECT EXISTS(SELECT FROM %I.%I WHERE %I = ANY($1))', dependency.namespace, dependency.relation, dependency.field)
            INTO linked USING CASE WHEN dependency.parent = 'public.services'::regclass THEN ARRAY[origin.id] ELSE old_connections END;
        IF linked THEN
            RAISE EXCEPTION 'Cannot merge Voice: an unmapped relation still references the legacy identity';
        END IF;
    END LOOP;

    -- A global disable continues to apply to every account. Enabling choices
    -- only transfer to accounts that previously opted into Voice.
    SELECT coalesce(jsonb_object_agg(function_name,
                   coalesce(state, CASE WHEN enabled THEN 'enabled' ELSE 'disabled' END)), '{}'::jsonb)
        INTO origin_globals FROM public.service_function_state WHERE service_id = origin.id;
    FOREACH tool IN ARRAY tools LOOP
        source_state := origin_globals->>tool;
        IF source_state = 'disabled' THEN
            SELECT coalesce(state, CASE WHEN enabled THEN 'enabled' ELSE 'disabled' END) INTO target_global
                FROM public.service_function_state WHERE service_id = destination.id AND capability_kind = 'tool' AND function_name = tool;
            IF NOT FOUND THEN
                UPDATE public.service_function_state SET service_id = destination.id
                    WHERE service_id = origin.id AND capability_kind = 'tool' AND function_name = tool;
            ELSIF target_global <> 'disabled' THEN
                RAISE EXCEPTION 'Cannot merge Voice: conflicting global policies for %', tool;
            END IF;
        ELSIF source_state IS NOT NULL AND NOT EXISTS (SELECT FROM public.connections WHERE id = ANY(old_connections) AND active) THEN
            RAISE EXCEPTION 'Cannot merge Voice: an enabled global policy has no active connection';
        END IF;
    END LOOP;

    FOR account IN SELECT c.*, a.deleted_at FROM public.connections c JOIN public.agents a ON a.id = c.agent_id
                   WHERE c.id = ANY(old_connections) ORDER BY c.id
    LOOP
        SELECT id INTO target_id FROM public.connections WHERE service_id = destination.id
            AND agent_id = account.agent_id AND singleton_key = 0;
        IF NOT FOUND THEN
            INSERT INTO public.connections (service_id, agent_id, active, singleton_key)
                VALUES (destination.id, account.agent_id, account.deleted_at IS NULL, 0) RETURNING id INTO target_id;
            IF destination.code = 'chat' THEN
                -- A Voice account alone never opts a user into the local Chat channel.
                INSERT INTO public.connection_params (connection_id, param_name, param_value)
                    VALUES (target_id, 'chat.channel_enabled', 'false');
            END IF;
            -- When the old Voice account was the only account, do not opt
            -- the agent into unrelated Conversation functions by creating one.
            INSERT INTO public.connection_function_state (connection_id, function_name, capability_kind, enabled, state)
                SELECT target_id, name, 'tool', false, 'disabled' FROM unnest(
                    CASE WHEN destination.code = 'conversation' THEN
                        ARRAY['conversation_choice_resolve', 'conversation_round_get', 'repository_show', 'chat_screenshot', 'voice_turn_get']
                    ELSE ARRAY['chat_choice_resolve', 'chat_round_get', 'chat_repository_show', 'chat_screenshot', 'voice_turn_get'] END
                ) AS tools_to_block(name);
        END IF;
        IF account.active THEN
            SELECT param_value INTO result_state FROM public.connection_params
                WHERE connection_id = target_id AND param_name = 'voice.auto_answer';
            IF NOT FOUND THEN
                INSERT INTO public.connection_params (connection_id, param_name, param_value)
                    VALUES (target_id, 'voice.auto_answer', 'true');
            ELSIF result_state IS DISTINCT FROM 'true' THEN
                RAISE EXCEPTION 'Cannot merge Voice: conflicting auto-answer settings';
            END IF;
        END IF;

        FOREACH tool IN ARRAY tools LOOP
            SELECT coalesce(state, CASE WHEN enabled THEN 'enabled' ELSE 'disabled' END) INTO source_state
                FROM public.connection_function_state WHERE connection_id = account.id AND capability_kind = 'tool' AND function_name = tool;
            SELECT coalesce(state, CASE WHEN enabled THEN 'enabled' ELSE 'disabled' END) INTO explicit_state
                FROM public.connection_function_state WHERE connection_id = target_id AND capability_kind = 'tool' AND function_name = tool;
            SELECT coalesce(state, CASE WHEN enabled THEN 'enabled' ELSE 'disabled' END) INTO target_global
                FROM public.service_function_state WHERE service_id = destination.id AND capability_kind = 'tool' AND function_name = tool;
            inherited_state := origin_globals->>tool;
            IF NOT account.active AND source_state IS NULL THEN
                IF explicit_state IS NOT NULL OR target_global IS NOT NULL THEN CONTINUE; END IF;
                result_state := 'disabled';
            ELSE
                result_state := coalesce(source_state, inherited_state,
                    CASE WHEN tool = 'voice_call_start' THEN 'ask' ELSE 'enabled' END);
            END IF;
            IF explicit_state IS NOT NULL THEN
                IF explicit_state <> result_state THEN
                    RAISE EXCEPTION 'Cannot merge Voice: conflicting local policies for %', tool;
                END IF;
            ELSIF target_global IS NOT NULL AND target_global IS DISTINCT FROM inherited_state AND target_global <> result_state THEN
                RAISE EXCEPTION 'Cannot merge Voice: conflicting global policies for %', tool;
            ELSIF source_state IS NOT NULL THEN
                UPDATE public.connection_function_state SET connection_id = target_id
                    WHERE connection_id = account.id AND capability_kind = 'tool' AND function_name = tool;
            ELSE
                INSERT INTO public.connection_function_state (connection_id, function_name, capability_kind, enabled, state)
                    VALUES (target_id, tool, 'tool', result_state = 'enabled', result_state);
            END IF;
        END LOOP;
    END LOOP;

    UPDATE public.service_action_authorizations a SET service_id = destination.id,
        connection_id = (SELECT id FROM public.connections c WHERE c.service_id = destination.id
                         AND c.agent_id = a.agent_id AND c.singleton_key = 0)
        WHERE a.service_id = origin.id OR a.connection_id = ANY(old_connections);
    DELETE FROM public.connections WHERE id = ANY(old_connections);
    DELETE FROM public.service_function_state WHERE service_id = origin.id;
    DELETE FROM public.services WHERE id = origin.id;
END
$voice_transfer$;
