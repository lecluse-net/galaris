-- Start with a file published through the real Document upload endpoint.
-- Convert its authoritative active membership into a retained reference.
BEGIN;

INSERT INTO role_privileges (role_id, privilege_id)
SELECT r.id, p.id FROM roles r CROSS JOIN privileges p
WHERE r.code = 'native-chat-browser-fixture' AND p.code = 'FILE_ACCESS'
ON CONFLICT DO NOTHING;

WITH retained AS (
    SELECT d.id, (d.metadata->'document_attachments')->0 AS asset
    FROM documents d JOIN document_attachments a ON a.document_id = d.id
    JOIN files f ON f.id = a.id
    WHERE d.id = :'document_id'::uuid AND a.id = :'attachment_id'::uuid
      AND a.active AND f.deleted_at IS NULL AND f.media_type = 'image/png'
      AND jsonb_array_length(d.metadata->'document_attachments') = 1
      AND ((d.metadata->'document_attachments')->0)->>'id' = :'attachment_id'
), moved AS (
    UPDATE documents d SET metadata = (d.metadata - 'document_attachments') ||
        jsonb_build_object('retained_document_attachments', jsonb_build_array(retained.asset))
    FROM retained WHERE d.id = retained.id RETURNING d.id
), recorded AS (
    UPDATE document_attachments a SET active = false FROM moved
    WHERE a.document_id = moved.id AND a.id = :'attachment_id'::uuid RETURNING a.id
)
SELECT count(*) = 1 AS retained FROM recorded \gset
\if :retained
COMMIT;
\else
ROLLBACK;
\quit 3
\endif
