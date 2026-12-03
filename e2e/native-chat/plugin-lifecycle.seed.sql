-- Limit the distinct fixture accounts to the permissions of this UI journey.
BEGIN;
INSERT INTO roles(code) VALUES ('native-plugin-editor'), ('native-plugin-reader');
INSERT INTO role_privileges (role_id, privilege_id)
SELECT r.id, p.id
FROM roles r CROSS JOIN privileges p
WHERE r.code IN ('native-plugin-editor', 'native-plugin-reader')
  AND (p.code IN ('PLUGIN_ACCESS', 'DOCUMENT_ACCESS')
       OR (r.code = 'native-plugin-editor' AND p.code = 'PLUGIN_EDIT'));

UPDATE assignments a SET is_default = false
FROM users u
WHERE a.user_id = u.id AND a.is_default
  AND u.email IN ('native-chat-browser@example.com', 'native-plugin-reader@example.com');

WITH accounts(email, role) AS (
    VALUES ('native-chat-browser@example.com', 'native-plugin-editor'),
           ('native-plugin-reader@example.com', 'native-plugin-reader')
)
INSERT INTO assignments(user_id, role_id, is_default)
SELECT u.id, r.id, true FROM accounts c
JOIN users u ON u.email = c.email JOIN roles r ON r.code = c.role;
COMMIT;
