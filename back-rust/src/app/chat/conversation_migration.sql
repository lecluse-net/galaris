-- The DbAdmin action owns the transaction and disables row filtering.
DO $migration$
DECLARE
    origin public.services%ROWTYPE;
    chat public.services%ROWTYPE;
    old_connections integer[];
    names constant jsonb := '{
        "conversation_choice_resolve":"chat_choice_resolve",
        "conversation_round_get":"chat_round_get",
        "repository_show":"chat_repository_show",
        "chat_choice_resolve":"chat_choice_resolve",
        "chat_round_get":"chat_round_get",
        "chat_repository_show":"chat_repository_show",
        "chat_screenshot":"chat_screenshot",
        "voice_call_start":"voice_call_start",
        "voice_call_stop":"voice_call_stop",
        "voice_call_list":"voice_call_list",
        "voice_turn_get":"voice_turn_get"
    }';
    tools text[];
    entry record;
    reply_to integer;
    explicit_state text;
    target_name text;
    target_value text;
    dependency record;
    linked boolean;
BEGIN
    -- Parent row locks fence concurrent FK references until the legacy IDs
    -- have been retired. Canonical and external connection IDs stay in place.
    PERFORM id FROM public.services WHERE code IN ('conversation', 'chat', 'platform_admin', 'voice')
        ORDER BY id FOR UPDATE;
    SELECT * INTO origin FROM public.services WHERE code = 'conversation';
    IF NOT FOUND THEN
        RETURN;
    END IF;
    IF EXISTS (SELECT FROM public.services WHERE code = 'platform_admin') THEN
        RAISE EXCEPTION 'Cannot merge Conversation before the retired Administration Service is migrated';
    END IF;
    SELECT * INTO chat FROM public.services WHERE code = 'chat';
    -- On the reference release Chat could be disabled. Its internal protocol,
    -- not the former mandatory flag, identifies the canonical account.
    IF NOT FOUND OR (chat.messenger_config->>'service') IS DISTINCT FROM 'internal' THEN
        RAISE EXCEPTION 'Cannot merge Conversation without an unambiguous native Chat Service';
    END IF;
    IF origin.can_disable OR origin.file_indexing_mode <> 'excluded'
        OR origin.capabilities <> '[]'::jsonb
        OR EXISTS (SELECT FROM unnest(ARRAY[origin.icon, origin.catalog, origin.mcp_config,
                   origin.rest_config, origin.file_share_config, origin.messenger_config,
                   origin.listener_config, origin.mail_config, origin.calendar_config, origin.work_config]) AS field(value)
                   WHERE NULLIF(value, 'null'::jsonb) IS NOT NULL)
        OR coalesce(NULLIF(origin.global_params, 'null'::jsonb), '{}'::jsonb) <> '{}'::jsonb
        OR origin.connection_schema NOT IN ('{}'::jsonb, '{"params":{}}'::jsonb)
        OR jsonb_typeof(origin.conversation_tools) IS DISTINCT FROM 'object'
        OR EXISTS (SELECT FROM jsonb_each(CASE WHEN jsonb_typeof(origin.conversation_tools) = 'object'
                 THEN origin.conversation_tools ELSE '{}'::jsonb END) WHERE value <> '[]'::jsonb) THEN
        RAISE EXCEPTION 'Cannot merge Conversation: custom Service settings require an explicit destination';
    END IF;

    PERFORM id FROM public.connections WHERE service_id IN (origin.id, chat.id) ORDER BY id FOR UPDATE;
    IF EXISTS (SELECT FROM public.connections WHERE service_id IN (origin.id, chat.id) AND singleton_key IS DISTINCT FROM 0) THEN
        RAISE EXCEPTION 'Cannot merge Conversation: more than one connection slot may apply to an agent';
    END IF;
    SELECT coalesce(array_agg(id), '{}'::integer[]) INTO old_connections
        FROM public.connections WHERE service_id = origin.id;
    SELECT array_agg(DISTINCT value) INTO tools FROM jsonb_each_text(names);
    PERFORM id FROM public.service_function_state WHERE service_id IN (origin.id, chat.id) ORDER BY id FOR UPDATE;
    PERFORM f.id FROM public.connection_function_state f JOIN public.connections c ON c.id = f.connection_id
        WHERE c.service_id IN (origin.id, chat.id) ORDER BY f.id FOR UPDATE OF f;
    PERFORM p.id FROM public.connection_params p JOIN public.connections c ON c.id = p.connection_id
        WHERE c.service_id IN (origin.id, chat.id) ORDER BY p.id FOR UPDATE OF p;
    PERFORM a.id FROM public.service_action_authorizations a LEFT JOIN public.connections c ON c.id = a.connection_id
        WHERE a.service_id IN (origin.id, chat.id) OR c.service_id IN (origin.id, chat.id)
        ORDER BY a.id FOR UPDATE OF a;

    IF EXISTS (SELECT FROM public.service_function_state f WHERE f.service_id = origin.id
                 AND (f.capability_kind <> 'tool' OR NOT (names ? f.function_name)))
        OR EXISTS (SELECT FROM public.connection_function_state f WHERE f.connection_id = ANY(old_connections)
                 AND (f.capability_kind <> 'tool' OR NOT (names ? f.function_name))) THEN
        RAISE EXCEPTION 'Cannot merge Conversation: unknown function policy';
    END IF;
    IF EXISTS (SELECT FROM public.connection_params p WHERE p.connection_id = ANY(old_connections)
                 AND (p.param_name <> 'voice.auto_answer' OR p.param_value NOT IN ('true', 'false'))) THEN
        RAISE EXCEPTION 'Cannot merge Conversation: an account setting requires an explicit destination';
    END IF;
    IF EXISTS (SELECT FROM public.service_action_authorizations a LEFT JOIN public.connections c ON c.id = a.connection_id
               WHERE (a.service_id = origin.id OR a.connection_id = ANY(old_connections))
                 AND (a.capability_kind <> 'tool' OR NOT (names ? a.capability_name)
                      OR (a.service_id IS NOT NULL AND a.service_id <> origin.id)
                      OR (c.id IS NOT NULL AND (c.service_id <> origin.id OR c.agent_id <> a.agent_id)))) THEN
        RAISE EXCEPTION 'Cannot merge Conversation: ambiguous authorization scope';
    END IF;
    IF EXISTS (SELECT FROM public.service_action_authorizations a
               WHERE (a.service_id = origin.id OR a.connection_id = ANY(old_connections))
                 AND (a.status = 'executing' OR (a.status IN ('pending', 'approved')
                      AND (a.expires_at IS NULL OR a.expires_at > transaction_timestamp())))) THEN
        RAISE EXCEPTION 'Cannot merge Conversation: an action authorization is still in progress';
    END IF;

    -- Archive/history-only agents retain an inactive destination account. A
    -- newly created destination starts without an internal channel, even if an
    -- old Conversation account opted into voice answering on external bridges.
    INSERT INTO public.connections (service_id, agent_id, active, singleton_key)
        SELECT chat.id, agent_id, false, 0 FROM (
            SELECT agent_id FROM public.connections WHERE id = ANY(old_connections)
            UNION
            SELECT agent_id FROM public.service_action_authorizations
                WHERE service_id = origin.id OR connection_id = ANY(old_connections)
        ) AS affected
        ON CONFLICT (service_id, agent_id, singleton_key) DO NOTHING;

    INSERT INTO public.connection_params (connection_id, param_name, param_value)
        SELECT id, 'chat.channel_enabled', 'false' FROM public.connections
        WHERE service_id = chat.id AND NOT active
        ON CONFLICT (connection_id, param_name) DO NOTHING;

    FOR entry IN
        SELECT p.id, p.param_value, c.active, a.deleted_at, target.id AS target_id
        FROM public.connection_params p JOIN public.connections c ON c.id = p.connection_id
        JOIN public.agents a ON a.id = c.agent_id
        JOIN public.connections target ON target.service_id = chat.id AND target.agent_id = c.agent_id
        WHERE p.connection_id = ANY(old_connections) ORDER BY p.id FOR UPDATE OF p
    LOOP
        target_value := CASE WHEN entry.active OR entry.deleted_at IS NOT NULL THEN entry.param_value ELSE 'false' END;
        SELECT id, param_value INTO reply_to, explicit_state FROM public.connection_params
            WHERE connection_id = entry.target_id AND param_name = 'voice.auto_answer' FOR UPDATE;
        IF NOT FOUND THEN
            UPDATE public.connection_params SET connection_id = entry.target_id, param_value = target_value
                WHERE id = entry.id;
        ELSIF explicit_state IS DISTINCT FROM target_value THEN
            RAISE EXCEPTION 'Cannot merge Conversation: conflicting automatic voice answer settings';
        ELSE
            DELETE FROM public.connection_params WHERE id = entry.id;
        END IF;
    END LOOP;

    -- A canonical rule retains its ID when an identical historical rule also
    -- exists. A conflicting explicit state always rolls back the full merge.
    FOR entry IN SELECT f.* FROM public.service_function_state f
        WHERE f.capability_kind = 'tool' AND (f.service_id = origin.id OR (f.service_id = chat.id
            AND names ? f.function_name AND (names->>f.function_name) <> f.function_name))
        ORDER BY f.id FOR UPDATE
    LOOP
        target_name := names->>entry.function_name;
        SELECT id, coalesce(state, CASE WHEN enabled THEN 'enabled' ELSE 'disabled' END)
            INTO reply_to, explicit_state FROM public.service_function_state
            WHERE service_id = chat.id AND capability_kind = 'tool' AND function_name = target_name AND id <> entry.id FOR UPDATE;
        IF NOT FOUND THEN
            UPDATE public.service_function_state SET service_id = chat.id, function_name = target_name WHERE id = entry.id;
        ELSIF explicit_state IS DISTINCT FROM coalesce(entry.state, CASE WHEN entry.enabled THEN 'enabled' ELSE 'disabled' END) THEN
            RAISE EXCEPTION 'Cannot merge Conversation: conflicting global function policies';
        ELSE
            DELETE FROM public.service_function_state WHERE id = entry.id;
        END IF;
    END LOOP;

    FOR entry IN SELECT f.*, target.id AS target_id FROM public.connection_function_state f
        JOIN public.connections c ON c.id = f.connection_id
        JOIN public.connections target ON target.service_id = chat.id AND target.agent_id = c.agent_id
        WHERE f.capability_kind = 'tool' AND (c.service_id = origin.id OR (c.service_id = chat.id
            AND names ? f.function_name AND (names->>f.function_name) <> f.function_name))
        ORDER BY f.id FOR UPDATE OF f
    LOOP
        target_name := names->>entry.function_name;
        SELECT id, coalesce(state, CASE WHEN enabled THEN 'enabled' ELSE 'disabled' END)
            INTO reply_to, explicit_state FROM public.connection_function_state
            WHERE connection_id = entry.target_id AND capability_kind = 'tool' AND function_name = target_name AND id <> entry.id FOR UPDATE;
        IF NOT FOUND THEN
            UPDATE public.connection_function_state SET connection_id = entry.target_id, function_name = target_name WHERE id = entry.id;
        ELSIF explicit_state IS DISTINCT FROM coalesce(entry.state, CASE WHEN entry.enabled THEN 'enabled' ELSE 'disabled' END) THEN
            RAISE EXCEPTION 'Cannot merge Conversation: conflicting local function policies';
        ELSE
            DELETE FROM public.connection_function_state WHERE id = entry.id;
        END IF;
    END LOOP;

    FOR entry IN
        SELECT target.id FROM public.connections target JOIN public.agents a ON a.id = target.agent_id
        WHERE target.service_id = chat.id AND a.deleted_at IS NULL AND NOT EXISTS (
            SELECT FROM public.connections c WHERE c.service_id = origin.id AND c.agent_id = target.agent_id AND c.active
        )
        ORDER BY target.id
    LOOP
        IF EXISTS (SELECT FROM public.connection_function_state f WHERE f.connection_id = entry.id
                   AND f.capability_kind = 'tool' AND f.function_name = ANY(tools)
                   AND coalesce(f.state, CASE WHEN f.enabled THEN 'enabled' ELSE 'disabled' END) <> 'disabled') THEN
            RAISE EXCEPTION 'Cannot merge Conversation: an inactive account retains an explicit function policy';
        END IF;
        INSERT INTO public.connection_function_state (connection_id, function_name, capability_kind, enabled, state)
            SELECT entry.id, tool, 'tool', false, 'disabled' FROM unnest(tools) AS tool
            ON CONFLICT (connection_id, capability_kind, function_name) DO NOTHING;
    END LOOP;

    UPDATE public.service_action_authorizations a SET service_id = chat.id, connection_id = target.id
        FROM public.connections target WHERE target.service_id = chat.id AND target.agent_id = a.agent_id
          AND (a.service_id = origin.id OR a.connection_id = ANY(old_connections));
    -- The signed request has not been reauthorized with the canonical name.
    -- Terminal history keeps the original name and encrypted receipt intact.
    UPDATE public.service_action_authorizations a SET status = 'invalidated', encrypted_arguments = NULL,
        notification_due_at = NULL, wake_due_at = transaction_timestamp(), finished_at = transaction_timestamp()
        WHERE (a.service_id = chat.id OR a.connection_id IN (SELECT id FROM public.connections WHERE service_id = chat.id))
            AND a.capability_kind = 'tool' AND names ? a.capability_name
            AND (names->>a.capability_name) <> a.capability_name AND a.status IN ('pending', 'approved');

    -- Messenger retains denormalized Service references as well as foreign keys.
    IF EXISTS (SELECT FROM public.messenger_messages WHERE service_id = origin.id)
        OR EXISTS (SELECT FROM public.messenger_interactions WHERE service_id = origin.id) THEN
        RAISE EXCEPTION 'Cannot merge Conversation: the legacy Service still owns Messenger data';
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
          AND NOT (n.nspname = 'public' AND c.relname = 'connections' AND child.attname = 'service_id' AND parent.attname = 'id'
                   AND fk.confrelid = 'public.services'::regclass)
          AND (fk.confrelid = 'public.services'::regclass OR cardinality(old_connections) > 0)
    LOOP
        IF dependency.parent_key <> 'id' THEN
            RAISE EXCEPTION 'Cannot merge Conversation: unmapped foreign key target';
        END IF;
        EXECUTE format('SELECT EXISTS(SELECT FROM %I.%I WHERE %I = ANY($1))', dependency.namespace, dependency.relation, dependency.field)
            INTO linked USING CASE WHEN dependency.parent = 'public.services'::regclass THEN ARRAY[origin.id] ELSE old_connections END;
        IF linked THEN
            RAISE EXCEPTION 'Cannot merge Conversation: an unmapped relation still references the legacy identity';
        END IF;
    END LOOP;

    DELETE FROM public.connections WHERE id = ANY(old_connections);
    DELETE FROM public.services WHERE id = origin.id;
    -- Mandatory Services provisions ordinary accounts after the move. Keep
    -- archived accounts inactive and preserve explicit native channel settings.
    UPDATE public.connections c SET active = true FROM public.agents a
        WHERE c.service_id = chat.id AND a.id = c.agent_id AND a.deleted_at IS NULL AND NOT c.active;
END
$migration$;
