-- Once Composer has seeded the isolated room, the real actor manages its
-- replying Agent. Dialogue via a team alone is not a File Share management grant.
BEGIN;

SELECT id AS human_id FROM users WHERE email = 'native-chat-browser@example.com' AND is_active \gset
SELECT id AS agent_id FROM agents WHERE code = 'native-chat-browser-observer' \gset
UPDATE agents SET user_id = :'human_id' WHERE id = :'agent_id';

INSERT INTO role_privileges (role_id, privilege_id)
SELECT r.id, p.id
FROM roles r CROSS JOIN privileges p
WHERE r.code = 'native-chat-browser-fixture' AND p.code IN ('DOCUMENT_ACCESS', 'DOCUMENT_EDIT');

UPDATE llms SET input_image = true WHERE code = 'synthetic-browser-composer';

INSERT INTO share_configs (id, resource_kind, created_by)
VALUES (:'granted_doc', 'document', :'human_id'), (:'human_doc', 'document', :'human_id');

INSERT INTO documents (id, title, provider_code, resource_id, content, content_profile_version,
    content_hash, size_bytes, owner_user_id, share_id, share_kind, created_by)
SELECT id, title, 'native', id::text, content, 1, encode(sha256(convert_to(content, 'UTF8')), 'hex'),
    octet_length(content), :'human_id', id, 'document', :'human_id'
FROM (VALUES
    (:'granted_doc'::uuid, 'Synthetic survey document', '<p>Synthetic shared sensor source.</p>'),
    (:'human_doc'::uuid, 'Human-only survey document', '<p>Synthetic private sensor source.</p>')
) AS source(id, title, content);

INSERT INTO share_grants (id, share_id, agent_id, can_write)
VALUES (gen_random_uuid(), :'granted_doc', :'agent_id', false);
COMMIT;
