BEGIN;
SELECT id AS editor FROM users WHERE email = 'native-chat-browser@example.com' AND is_active \gset
SELECT id AS outsider FROM users WHERE email = 'native-chat-owner@example.com' AND is_active \gset
INSERT INTO roles(code) VALUES ('native-document-navigation-editor') RETURNING id AS editor_role \gset
INSERT INTO roles(code) VALUES ('native-document-navigation-outsider') RETURNING id AS outsider_role \gset
INSERT INTO role_privileges (role_id,privilege_id)
SELECT :'editor_role',id FROM privileges
WHERE code IN ('AGENT_ACCESS','DOCUMENT_ACCESS','DOCUMENT_EDIT','CHAT_ACCESS','PARAMS_ACCESS');
INSERT INTO role_privileges (role_id,privilege_id)
SELECT :'outsider_role',id FROM privileges WHERE code = 'DOCUMENT_ACCESS';
DELETE FROM assignments WHERE user_id IN (:'editor', :'outsider');
INSERT INTO assignments (user_id,role_id,is_default) VALUES
    (:'editor',:'editor_role',true), (:'outsider',:'outsider_role',true);
INSERT INTO titles(label,gender) VALUES ('Synthetic editor','X') RETURNING id AS title \gset
INSERT INTO agents(user_id,title_id,first_name,last_name,code)
VALUES (:'editor',:'title','Synthetic','Navigation Editor','synthetic-document-navigation-editor');
COMMIT;
