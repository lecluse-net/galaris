-- Counts cover the managed search results before the decision tabs are applied.
WITH visible AS (
    SELECT p.id,p.agent_id,p.permission_key,p.question,p.allowed,p.approver_user_id,
           p.created_at,p.answered_at,p.interaction_id,coalesce(a.user_id = p.approver_user_id, false) AS active
    FROM permission_decisions p
    LEFT JOIN agents a ON a.id = p.agent_id AND a.deleted_at IS NULL
    WHERE p.deleted_at IS NULL AND ($2 OR a.user_id = $1)
      AND ($3::integer IS NULL OR p.agent_id = $3)
      AND ($4 = '' OR strpos(lower(p.question), $4) > 0 OR strpos(lower(p.permission_key), $4) > 0)
), filtered AS (
    SELECT * FROM visible
    WHERE ($5::boolean IS NULL OR (allowed IS NULL) = $5)
      AND ($6::boolean IS NULL OR allowed = $6)
), page AS (
    SELECT * FROM filtered ORDER BY created_at DESC, id LIMIT $7 OFFSET $8
), details AS (
    SELECT p.*, coalesce(nullif(coalesce(u.display_name, u.email), ''), p.approver_user_id::text) AS approver_label,
           coalesce(i.body, p.question) AS prompt, i.options,
           p.active AND p.approver_user_id = $1 AS responsible,
           coalesce(i.status = 'PENDING' AND (i.expires_at IS NULL OR i.expires_at > statement_timestamp()), false) AS open
    FROM page p
    LEFT JOIN users u ON u.id = p.approver_user_id
    LEFT JOIN messenger_interactions i ON p.allowed IS NULL AND i.id = p.interaction_id
)
SELECT jsonb_build_object(
    'total', (SELECT count(*) FROM filtered),
    'counts', (SELECT jsonb_build_object(
        'allowed', count(*) FILTER (WHERE allowed),
        'denied', count(*) FILTER (WHERE NOT allowed),
        'pending', count(*) FILTER (WHERE allowed IS NULL)) FROM visible),
    'items', coalesce(jsonb_agg(jsonb_build_object(
        'id', id, 'agent_id', agent_id, 'permission_key', permission_key,
        'question', prompt, 'allowed', allowed, 'approver_user_id', approver_user_id,
        'approver_label', approver_label, 'created_at', created_at, 'answered_at', answered_at,
        'active', active, 'can_decide', responsible AND allowed IS NOT NULL,
        'can_answer', responsible AND open,
        'options', CASE WHEN responsible AND open THEN coalesce((
            SELECT jsonb_agg(jsonb_build_object('id', opt->>'id', 'label', opt->>'label') ORDER BY position)
            FROM jsonb_array_elements(options) WITH ORDINALITY AS choices(opt, position)
        ), '[]'::jsonb) ELSE '[]'::jsonb END
    ) ORDER BY created_at DESC, id), '[]'::jsonb)
) FROM details
