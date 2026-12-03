DO $$
DECLARE
    reader_id integer := (SELECT id FROM users WHERE email = 'native-chat-browser@example.com');
    manager_id integer := (SELECT id FROM users WHERE email = 'native-chat-owner@example.com');
    north_id integer := (SELECT id FROM agent_groups WHERE name = 'Synthetic North');
    south_id integer := (SELECT id FROM agent_groups WHERE name = 'Synthetic South');
BEGIN
    IF ARRAY(SELECT team_id FROM team_users WHERE user_id = reader_id) <> ARRAY[south_id] THEN
        RAISE EXCEPTION 'The real team write did not retain only the South membership';
    END IF;
    IF (SELECT count(*) FROM team_audit WHERE action = 'team.human' AND created_by = manager_id
            AND details @> jsonb_build_object('team',north_id,'user',reader_id,'before',true,'after',false)) <> 1 THEN
        RAISE EXCEPTION 'The North removal has no unique manager audit';
    END IF;
    IF (SELECT count(*) FROM agents WHERE (code,first_name) IN
          (('native-browser-team-north','Synthetic North Agent'),('native-browser-team-south','Synthetic South Agent'))
          AND deleted_at IS NULL) <> 2
        OR (SELECT count(*) FROM connections c JOIN agents a ON a.id=c.agent_id JOIN services s ON s.id=c.service_id
            WHERE a.code='native-browser-team-north' AND s.code='native-browser-team-connector' AND c.active) <> 1 THEN
        RAISE EXCEPTION 'Revoking team access or a denied edit changed the underlying business records';
    END IF;
END $$;

SELECT 'One audited North removal; South retained, with both agent profiles and the connection unchanged.';
