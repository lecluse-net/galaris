-- The account was created by native signup. Grant two synthetic, non-admin
-- roles only in the disposable browser database.
BEGIN;

SELECT id AS human_id FROM users WHERE email = 'native-chat-browser@example.com' AND is_active \gset
INSERT INTO roles (code, display_name) VALUES ('native-browser-role-original', 'Synthetic operator')
RETURNING id AS original_id \gset
INSERT INTO roles (code, display_name) VALUES ('native-browser-role-target', 'Synthetic reviewer')
RETURNING id AS target_id \gset

UPDATE assignments SET is_default = false WHERE user_id = :'human_id';
INSERT INTO assignments (user_id, role_id, is_default) VALUES
    (:'human_id', :'original_id', true), (:'human_id', :'target_id', false);

COMMIT;
