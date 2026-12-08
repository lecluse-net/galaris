, history AS (
    SELECT r.revision,r.work_id,r.content_hash,r.document_content_version,
           lag(r.content_hash) OVER (ORDER BY r.revision) AS previous_hash,
           r.media_type,r.content_profile_version,r.format_version,r.author_agent_id,r.author_user_id,
           r.created_at,a.document_format
    FROM access a JOIN public.document_revisions r ON r.document_id = a.id
    WHERE a.allowed
), versions AS (
    SELECT * FROM history h WHERE h.document_content_version IS TRUE
       OR (h.document_content_version IS NULL AND (h.revision = 1 OR (
           h.work_id IS NOT NULL AND h.previous_hash IS NOT NULL AND h.previous_hash <> h.content_hash
       )))
), page AS (
    SELECT revision,media_type,content_profile_version,document_format,format_version,
           work_id AS task_id,content_hash,author_agent_id,author_user_id,created_at
    FROM versions ORDER BY revision DESC LIMIT $7 OFFSET $8
)
SELECT a.allowed,
       (SELECT count(*) FROM versions) AS total,
       COALESCE((SELECT jsonb_agg(to_jsonb(page) ORDER BY revision DESC) FROM page), '[]'::jsonb) AS items
FROM access a
