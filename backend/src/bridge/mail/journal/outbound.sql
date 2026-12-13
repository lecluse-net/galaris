-- Keep the count and page at one decision time, including on an empty page.
-- Materialize only identifiers and decision metadata, never SMTP payloads.
WITH visible AS (
    SELECT d.id, d.created_at, d.status, d.authorization_id,
           CASE WHEN a.status IN ('pending', 'approved') AND a.expires_at <= statement_timestamp()
                THEN 'expired' ELSE a.status END AS authorization_status,
           CASE WHEN a.decision_source = 'human' AND a.decided_at IS NOT NULL
                THEN a.approver_user_id ELSE d.reviewed_by_user_id END AS reviewed_by_user_id,
           CASE WHEN a.decision_source = 'human' THEN coalesce(a.decided_at, d.reviewed_at)
                ELSE d.reviewed_at END AS reviewed_at
    FROM public.mail_outbound_deliveries d
    LEFT JOIN public.service_action_authorizations a
        ON a.id = d.authorization_id AND a.agent_id = d.agent_id
        AND a.connection_id IS NOT DISTINCT FROM d.connection_id
    WHERE ($1::boolean OR EXISTS (
        SELECT FROM public.agents agent
        WHERE agent.id = d.agent_id AND agent.user_id = $2 AND agent.deleted_at IS NULL
    ))
    AND ($3::integer IS NULL OR d.agent_id = $3)
    AND ($4::text IS NULL OR d.agent_label ILIKE $4 OR d.sender_address ILIKE $4
        OR d.subject ILIKE $4 OR d.body ILIKE $4 OR d.to_addresses::text ILIKE $4
        OR d.cc_addresses::text ILIKE $4 OR d.bcc_addresses::text ILIKE $4)
    AND ($5::uuid IS NULL OR d.id = $5)
), matching AS (
    SELECT * FROM visible
    WHERE $6::boolean IS NULL OR $6 = (
        (authorization_id IS NULL AND status = 'pending_approval')
        OR (coalesce(authorization_status = 'pending', false) AND status IN ('claimed', 'pending_approval'))
    )
), page AS (
    SELECT *,
        CASE WHEN status IN ('claimed', 'pending_approval') AND authorization_status IS NOT NULL
            THEN CASE authorization_status
                WHEN 'pending' THEN 'pending_approval'
                WHEN 'denied' THEN 'rejected'
                WHEN 'expired' THEN 'error'
                WHEN 'invalidated' THEN 'error'
                WHEN 'failed' THEN 'error'
                WHEN 'outcome_unknown' THEN 'uncertain'
                ELSE 'claimed' END
            ELSE status END AS delivery_status
    FROM matching ORDER BY created_at DESC, id DESC OFFSET $7::bigint LIMIT $8::bigint
), items AS (
    SELECT d.id, d.created_at,
           to_jsonb(summary) || CASE WHEN $5 IS NULL THEN '{}'::jsonb
                ELSE jsonb_build_object('body',d.body,'html_body',d.html_body,
                    'attachments',d.attachment_metadata,'message_id',d.rfc_message_id,
                    'disclosure_version',d.ai_disclosure_version,'smtp_response_code',d.smtp_response_code)
           END AS item
    FROM page p
    JOIN public.mail_outbound_deliveries d ON d.id = p.id
    LEFT JOIN public.users approver ON approver.id = d.approver_user_id
    LEFT JOIN public.users reviewer ON reviewer.id = p.reviewed_by_user_id
    CROSS JOIN LATERAL (
        SELECT d.id, d.connection_id, d.agent_id, d.agent_label, d.sender_address, d.delivery_kind,
               d.to_addresses, d.cc_addresses, d.bcc_addresses, d.subject,
               left(trim(regexp_replace(d.body, '[[:space:]]+', ' ', 'g')), 240) AS body_preview,
               jsonb_array_length(d.attachment_metadata) AS attachment_count,
               p.delivery_status AS status, d.approval_required, d.authorization_id, p.authorization_status,
               d.approver_user_id, coalesce(nullif(approver.display_name,''),approver.email) AS approver_label,
               p.reviewed_by_user_id, coalesce(nullif(reviewer.display_name,''),reviewer.email) AS reviewed_by_label,
               p.reviewed_at, d.rejection_reason, d.accepted_recipients, d.rejected_recipients,
               d.created_at, d.updated_at, d.sent_at,
               coalesce(p.delivery_status = 'pending_approval' AND d.approver_user_id = $2
                        AND (d.authorization_id IS NULL OR p.authorization_status = 'pending'), false) AS can_review
    ) summary
)
SELECT jsonb_build_object(
    'items', coalesce(jsonb_agg(item ORDER BY created_at DESC, id DESC), '[]'::jsonb),
    'total', (SELECT count(*) FROM matching), 'offset', $7, 'limit', $8
) FROM items
