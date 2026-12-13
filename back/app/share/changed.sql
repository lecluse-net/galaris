() RETURNS trigger LANGUAGE plpgsql SET search_path = pg_catalog, public AS $$
DECLARE
    keys uuid[];
    teams integer[];
    member_user integer;
    member_agent integer;
BEGIN
    -- A membership change must see any concurrent grant to its team, and vice versa.
    -- Use the existing account-sharing lock before collecting affected shares.
    IF TG_TABLE_NAME IN ('team_users','agent_teams','agent_groups','users','agents') THEN
        IF TG_OP='UPDATE' AND TG_TABLE_NAME='users' THEN
            IF NEW.is_active=OLD.is_active THEN RETURN NULL; END IF;
        ELSIF TG_OP='UPDATE' AND TG_TABLE_NAME='agents' THEN
            IF NEW.deleted_at IS NOT DISTINCT FROM OLD.deleted_at THEN RETURN NULL; END IF;
        END IF;
        PERFORM pg_advisory_xact_lock(1195656264,0);
    ELSE
        PERFORM pg_advisory_xact_lock_shared(1195656264,0);
    END IF;
    IF TG_TABLE_NAME = 'share_configs' THEN
        keys := ARRAY[NEW.id];
    ELSIF TG_TABLE_NAME IN ('team_users','agent_teams','agent_groups') THEN
        IF TG_TABLE_NAME = 'agent_groups' THEN
            teams := ARRAY[OLD.id];
        ELSE
            teams := ARRAY[OLD.team_id, NEW.team_id];
            IF TG_TABLE_NAME = 'team_users' THEN member_user := OLD.user_id;
            ELSE member_agent := OLD.agent_id;
            END IF;
        END IF;
        -- Include the departing owner even when the membership has already disappeared.
        keys := ARRAY(
            SELECT share_id FROM share_grants WHERE team_id = ANY(teams)
            UNION
            SELECT s.share_id FROM share_sources s JOIN share_configs c ON c.id=s.share_id
            WHERE c.group_access>0 AND (
                s.owner_user_id=member_user OR s.owner_agent_id=member_agent
                OR s.owner_user_id IN (SELECT user_id FROM team_users WHERE team_id=ANY(teams))
                OR s.owner_agent_id IN (SELECT agent_id FROM agent_teams WHERE team_id=ANY(teams))
            )
        );
    ELSIF TG_TABLE_NAME IN ('users','agents') THEN
        IF TG_TABLE_NAME = 'users' THEN
            member_user := NEW.id;
        ELSE
            member_agent := NEW.id;
        END IF;
        keys := ARRAY(
            SELECT id FROM share_configs WHERE deleted_at IS NULL AND global_access>0
            UNION SELECT share_id FROM share_effective_access WHERE user_id=member_user OR agent_id=member_agent
            UNION SELECT share_id FROM share_sources WHERE owner_user_id=member_user OR owner_agent_id=member_agent
            UNION SELECT share_id FROM process_definitions WHERE owner_user_id=member_user OR agent_id=member_agent
            UNION SELECT share_id FROM share_grants WHERE user_id=member_user OR agent_id=member_agent
                OR team_id IN (SELECT team_id FROM team_users WHERE user_id=member_user
                               UNION SELECT team_id FROM agent_teams WHERE agent_id=member_agent)
            UNION SELECT id FROM share_configs WHERE group_access>0 AND deleted_at IS NULL
                AND TG_OP='UPDATE'
        );
    ELSE
        keys := array_remove(ARRAY[OLD.share_id, NEW.share_id], NULL);
    END IF;
    PERFORM refresh_share_access(keys);
    RETURN NULL;
END $$
