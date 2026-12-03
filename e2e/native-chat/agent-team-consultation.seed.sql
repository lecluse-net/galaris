-- The two human accounts were registered through the native HTTP endpoint.
-- Prepare roles and pre-existing business data in the disposable database.
BEGIN;

SELECT id AS reader_id FROM users WHERE email = 'native-chat-browser@example.com' AND is_active \gset
SELECT id AS manager_id FROM users WHERE email = 'native-chat-owner@example.com' AND is_active \gset
INSERT INTO roles(code) VALUES ('native-browser-agent-consultation') RETURNING id AS reader_role \gset
INSERT INTO roles(code) VALUES ('native-browser-team-members') RETURNING id AS manager_role \gset
INSERT INTO role_privileges (role_id, privilege_id)
SELECT :'reader_role', id FROM privileges WHERE code IN ('AGENT_ACCESS', 'CONNECTION_ACCESS');
INSERT INTO role_privileges (role_id, privilege_id)
SELECT :'manager_role', id FROM privileges WHERE code IN ('TEAM_ACCESS', 'TEAM_MEMBERS_EDIT');
DELETE FROM assignments WHERE user_id IN (:'reader_id', :'manager_id');
INSERT INTO assignments (user_id, role_id, is_default) VALUES
    (:'reader_id', :'reader_role', true), (:'manager_id', :'manager_role', true);

INSERT INTO agent_groups(name,manager_user_id) VALUES ('Synthetic North', :'manager_id') RETURNING id AS north_id \gset
INSERT INTO agent_groups(name,manager_user_id) VALUES ('Synthetic South', :'manager_id') RETURNING id AS south_id \gset
INSERT INTO team_users(team_id,user_id) VALUES
    (:'north_id', :'reader_id'), (:'south_id', :'reader_id'),
    (:'north_id', :'manager_id'), (:'south_id', :'manager_id');

INSERT INTO titles(label,gender) VALUES ('Synthetic consultant','X') RETURNING id AS title_id \gset
INSERT INTO agents(user_id,title_id,first_name,last_name,code,job_description)
VALUES (:'manager_id', :'title_id', 'Synthetic North Agent', '', 'native-browser-team-north', '<p>Synthetic team profile</p>')
RETURNING id AS north_agent \gset
INSERT INTO agents(user_id,title_id,first_name,last_name,code,job_description)
VALUES (:'manager_id', :'title_id', 'Synthetic South Agent', '', 'native-browser-team-south', '<p>Synthetic team profile</p>')
RETURNING id AS south_agent \gset
INSERT INTO agent_teams(agent_id,team_id) VALUES (:'north_agent', :'north_id'), (:'south_agent', :'south_id');

INSERT INTO services(code,label,description,connection_schema,global_params)
VALUES ('native-browser-team-connector', 'Synthetic team connector', '',
        '{"params":{"host":{"type":"string","required":false,"default":"","description":"Synthetic host"}}}',
        '{"host":{"value":"synthetic-team-global.invalid","forced":true}}') RETURNING id AS service_id \gset
INSERT INTO connections(service_id,agent_id,active) VALUES (:'service_id', :'north_agent',true);

COMMIT;
